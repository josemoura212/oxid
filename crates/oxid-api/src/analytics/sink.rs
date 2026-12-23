//! The sink: where a batch of clicks goes, and where a summary comes from.
//!
//! An enum, not `Box<dyn Trait>`: two variants known at compile time, and a
//! trait object with `async fn` would still need `#[async_trait]` and an
//! allocation per call. `Disabled` is the load-test switch — the redirect path
//! must be measurable with analytics contributing nothing, the way
//! `Cache::disabled()` already works.

use std::time::Duration;

use clickhouse::{Client, Row};
use serde::Deserialize;
use sqlx::types::chrono::DateTime;

use super::{Breakdown, ClickEvent, DateRange, SCHEMA, SeriesGroup, Slice, Summary, TimePoint};
use crate::configuration::{AnalyticsBackend, AnalyticsSettings};

/// The longest a schema attempt or a step of a batch write waits on the server.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// How long between schema attempts while the server is not answering.
const SCHEMA_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// Ceilings on every dashboard query, sent as parameters of each HTTP request.
/// The server has a 4Gi limit on a node with 2 cores shared with everything
/// else. `readonly` is there because the server only cancels an abandoned HTTP
/// query when it is a read-only one.
const READ_SETTINGS: [(&str, &str); 5] = [
    ("readonly", "2"),
    ("max_execution_time", "5"),
    ("max_memory_usage", "536870912"),
    ("max_threads", "1"),
    ("cancel_http_readonly_queries_on_client_close", "1"),
];

/// The totals row. Column order, not field names, has to match the SELECT — the
/// driver reads rows positionally (`RowBinary`).
#[derive(Row, Deserialize)]
struct Totals {
    total: u64,
    unique: u64,
}

/// One day's bucket, `at` as a Unix timestamp to avoid `DateTime` deserialization.
#[derive(Row, Deserialize)]
struct Bucket {
    at: u32,
    clicks: u64,
}

/// One grouped bucket for the overview: the same as [`Bucket`] but carrying the
/// code it belongs to, so a single query covers every one of an owner's links.
#[derive(Row, Deserialize)]
struct GroupBucket {
    code_id: i64,
    at: u32,
    clicks: u64,
}

/// One row of the breakdown, labelled with the dimension it came from — the
/// column that lets three rankings share one query.
#[derive(Row, Deserialize)]
struct Ranked {
    dimension: String,
    value: String,
    clicks: u64,
}

#[derive(Clone)]
pub enum ClickSink {
    Disabled,
    // Boxed so the enum is not sized by its heaviest variant: `Disabled` carries
    // nothing, and an unboxed `Client` would make every `ClickSink` — including
    // the disabled one — pay that width.
    ClickHouse {
        writer: Box<Client>,
        /// The writer plus `READ_SETTINGS`.
        reader: Box<Client>,
    },
}

// `clickhouse::Client` is not `Debug`, and `AppState` derives it.
impl std::fmt::Debug for ClickSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let variant = match self {
            Self::Disabled => "Disabled",
            Self::ClickHouse { .. } => "ClickHouse",
        };
        f.debug_tuple("ClickSink").field(&variant).finish()
    }
}

impl ClickSink {
    /// A sink that stores nothing and answers empty. The default, and what the
    /// load-test stages run with.
    pub const fn disabled() -> Self {
        Self::Disabled
    }

    /// Whether a backend is configured, reachable or not. A disabled sink gets no
    /// writer, so it costs the redirect nothing beyond a branch.
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::ClickHouse { .. })
    }

    /// Builds the clients and ensures the table exists.
    ///
    /// Running the DDL on connect is deliberate: `CREATE TABLE IF NOT EXISTS` is
    /// idempotent, so the schema travels with the code instead of a separate
    /// migration step a fresh environment can forget.
    ///
    /// A server that does not answer **does not fail the boot**, and does not turn
    /// analytics off either: the table is created in the background once it
    /// does. This is the opposite of the cache, on purpose: a cache that cannot
    /// connect means every read is slow, a problem worth stopping for; analytics
    /// touches no redirect, so letting it take the whole API down would be a
    /// side-channel outranking the product. Batches written meanwhile are
    /// dropped.
    pub async fn connect(settings: &AnalyticsSettings) -> Self {
        match settings.backend {
            AnalyticsBackend::Off => Self::Disabled,
            AnalyticsBackend::ClickHouse => {
                let ch = &settings.clickhouse;
                let client = Client::default()
                    .with_url(ch.url())
                    .with_user(&ch.user)
                    .with_password(ch.password())
                    .with_database(&ch.database);

                if let Err(err) = create_schema(&client).await {
                    tracing::warn!(%err, "analytics backend unreachable; will keep trying");
                    tokio::spawn(create_schema_when_reachable(client.clone()));
                }

                let reader = READ_SETTINGS
                    .into_iter()
                    .fold(client.clone(), |reader, (name, value)| {
                        reader.with_setting(name, value)
                    });

                Self::ClickHouse {
                    writer: Box::new(client),
                    reader: Box::new(reader),
                }
            }
        }
    }

    /// Writes a batch. The worker accumulates events and calls this — never one
    /// event at a time, because ClickHouse turns small frequent inserts into a
    /// storm of parts it then has to merge.
    ///
    /// An empty batch is a no-op, not an empty insert: the worker can wake on a
    /// timer with nothing buffered, and opening an insert for zero rows is pure
    /// round trip.
    pub async fn record(&self, batch: &[ClickEvent]) -> Result<(), SinkError> {
        match self {
            Self::Disabled => Ok(()),
            Self::ClickHouse { writer, .. } => {
                if batch.is_empty() {
                    return Ok(());
                }

                // `insert` first asks the server for the table's columns, and
                // `with_timeouts` does not cover that request.
                let mut insert = tokio::time::timeout(
                    REQUEST_TIMEOUT,
                    writer.insert::<ClickEvent>("click_events"),
                )
                .await
                .map_err(|_| clickhouse::error::Error::TimedOut)??
                .with_timeouts(Some(REQUEST_TIMEOUT), Some(REQUEST_TIMEOUT));
                for event in batch {
                    insert.write(event).await?;
                }
                insert.end().await?;
                Ok(())
            }
        }
    }

    /// Reads the summary for a set of codes over a range.
    ///
    /// A slice rather than one id because both dashboards ask this question: the
    /// single-link screen passes one code, the aggregate passes every code the
    /// account owns. `uniq` is why they cannot be the same call twice — a visitor
    /// who opened two of the owner's links is one visitor, and summing per-link
    /// uniques would count them twice.
    ///
    /// Unlike [`record`], the read does not abstract across backends — the query
    /// is a ClickHouse dialect (`toStartOfDay`, `uniq`), which is exactly why the
    /// signature keeps `summary` separate from `record`.
    ///
    /// Timestamps cross as Unix seconds rather than serialized `DateTime`s: it
    /// sidesteps every ambiguity about how the driver formats a `DateTime` for a
    /// bound parameter, and `fromUnixTimestamp` / `toUnixTimestamp` keep both
    /// ends in the same unit.
    pub async fn summary(&self, code_ids: &[i64], range: DateRange) -> Result<Summary, SinkError> {
        match self {
            Self::Disabled => Ok(Summary::empty()),
            // `IN []` matches nothing, so the round trip is skipped rather than
            // spent learning that.
            Self::ClickHouse { .. } if code_ids.is_empty() => Ok(Summary::empty()),
            Self::ClickHouse { reader: client, .. } => {
                let from = range.from.timestamp();
                let to = range.to.timestamp();

                let totals = client
                    .query(
                        "SELECT count() AS total, uniq(visitor_hash) AS unique \
                         FROM click_events \
                         WHERE code_id IN ? \
                           AND created_at >= fromUnixTimestamp(?) \
                           AND created_at <  fromUnixTimestamp(?)",
                    )
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .fetch_one::<Totals>()
                    .await?;

                // Daily buckets, matching the dashboard's day axis. Hourly is a
                // later refinement gated on the selected range.
                let buckets = client
                    .query(
                        "SELECT toUnixTimestamp(toStartOfDay(created_at)) AS at, count() AS clicks \
                         FROM click_events \
                         WHERE code_id IN ? \
                           AND created_at >= fromUnixTimestamp(?) \
                           AND created_at <  fromUnixTimestamp(?) \
                         GROUP BY at ORDER BY at",
                    )
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .fetch_all::<Bucket>()
                    .await?;

                let series = buckets
                    .into_iter()
                    .filter_map(|b| {
                        DateTime::from_timestamp(i64::from(b.at), 0).map(|at| TimePoint {
                            at,
                            clicks: b.clicks,
                        })
                    })
                    .collect();

                Ok(Summary {
                    total: totals.total,
                    unique: totals.unique,
                    series,
                })
            }
        }
    }

    /// The ranked dimensions for a set of codes: countries, devices, referrers.
    ///
    /// One round trip for all three, not three. The `UNION ALL` labels each row
    /// with the dimension it came from, and `LIMIT n BY dimension` — a ClickHouse
    /// extension, not standard SQL — keeps the top `n` *within each group* rather
    /// than the top `n` overall. Without it, one popular country would fill the
    /// whole result and the device list would come back empty.
    ///
    /// Bots are excluded from the lists and counted on their own. Empty values are
    /// dropped too: a click with no `Referer` is the normal case, not a referrer
    /// called "".
    pub async fn breakdown(
        &self,
        code_ids: &[i64],
        range: DateRange,
        limit: u8,
    ) -> Result<Breakdown, SinkError> {
        match self {
            Self::Disabled => Ok(Breakdown::default()),
            Self::ClickHouse { .. } if code_ids.is_empty() => Ok(Breakdown::default()),
            Self::ClickHouse { reader: client, .. } => {
                let from = range.from.timestamp();
                let to = range.to.timestamp();

                let bots = client
                    .query(
                        "SELECT count() FROM click_events \
                         WHERE code_id IN ? \
                           AND created_at >= fromUnixTimestamp(?) \
                           AND created_at <  fromUnixTimestamp(?) \
                           AND is_bot = 1",
                    )
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .fetch_one::<u64>()
                    .await?;

                let rows = client
                    .query(
                        "SELECT dimension, value, clicks FROM ( \
                             SELECT 'country' AS dimension, country AS value, count() AS clicks \
                             FROM click_events \
                             WHERE code_id IN ? AND created_at >= fromUnixTimestamp(?) \
                               AND created_at < fromUnixTimestamp(?) AND is_bot = 0 AND country != '' \
                             GROUP BY value \
                             UNION ALL \
                             SELECT 'device' AS dimension, device AS value, count() AS clicks \
                             FROM click_events \
                             WHERE code_id IN ? AND created_at >= fromUnixTimestamp(?) \
                               AND created_at < fromUnixTimestamp(?) AND is_bot = 0 AND device != '' \
                             GROUP BY value \
                             UNION ALL \
                             SELECT 'referer' AS dimension, referer_host AS value, count() AS clicks \
                             FROM click_events \
                             WHERE code_id IN ? AND created_at >= fromUnixTimestamp(?) \
                               AND created_at < fromUnixTimestamp(?) AND is_bot = 0 AND referer_host != '' \
                             GROUP BY value \
                         ) ORDER BY dimension, clicks DESC, value LIMIT ? BY dimension",
                    )
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .bind(limit)
                    .fetch_all::<Ranked>()
                    .await?;

                let mut breakdown = Breakdown {
                    bots,
                    ..Breakdown::default()
                };

                for row in rows {
                    let slice = Slice {
                        value: row.value,
                        clicks: row.clicks,
                    };

                    match row.dimension.as_str() {
                        "country" => breakdown.countries.push(slice),
                        "device" => breakdown.devices.push(slice),
                        "referer" => breakdown.referrers.push(slice),
                        // The query is the only producer of this column, so an
                        // unknown label means the SELECT and this match drifted
                        // apart. Dropping the row keeps the dashboard honest
                        // rather than filing it under the wrong heading.
                        _ => {}
                    }
                }

                Ok(breakdown)
            }
        }
    }

    /// Daily buckets for the `limit` most clicked of `code_ids`, one query rather
    /// than one per link. The cut happens in ClickHouse, so an account with
    /// thousands of links does not stream all of their series back.
    ///
    /// The rows come back sorted by `(code_id, at)`, so folding them into groups
    /// is a single pass with no map. Each group's sparse series and its window
    /// total go up to the handler, which aligns them to a shared day axis — the
    /// query stays a plain group-by and the presentation concern stays out of it.
    ///
    /// `IN ?` binds the slice as a ClickHouse array. An empty slice never reaches
    /// the query: it would render `IN []` and match nothing anyway, so the caller
    /// is short-circuited to an empty result.
    pub async fn overview(
        &self,
        code_ids: &[i64],
        range: DateRange,
        limit: u8,
    ) -> Result<Vec<SeriesGroup>, SinkError> {
        match self {
            Self::Disabled => Ok(Vec::new()),
            Self::ClickHouse { .. } if code_ids.is_empty() => Ok(Vec::new()),
            Self::ClickHouse { reader: client, .. } => {
                let from = range.from.timestamp();
                let to = range.to.timestamp();

                let rows = client
                    .query(
                        "SELECT code_id, toUnixTimestamp(toStartOfDay(created_at)) AS at, count() AS clicks \
                         FROM click_events \
                         WHERE code_id IN ( \
                             SELECT code_id FROM click_events \
                             WHERE code_id IN ? AND created_at >= fromUnixTimestamp(?) \
                               AND created_at < fromUnixTimestamp(?) \
                             GROUP BY code_id ORDER BY count() DESC, code_id LIMIT ? \
                           ) \
                           AND created_at >= fromUnixTimestamp(?) \
                           AND created_at <  fromUnixTimestamp(?) \
                         GROUP BY code_id, at ORDER BY code_id, at",
                    )
                    .bind(code_ids)
                    .bind(from)
                    .bind(to)
                    .bind(limit)
                    .bind(from)
                    .bind(to)
                    .fetch_all::<GroupBucket>()
                    .await?;

                let mut groups: Vec<SeriesGroup> = Vec::new();
                for row in rows {
                    let Some(at) = DateTime::from_timestamp(i64::from(row.at), 0) else {
                        continue;
                    };
                    let point = TimePoint {
                        at,
                        clicks: row.clicks,
                    };

                    match groups.last_mut() {
                        Some(group) if group.code_id == row.code_id => {
                            group.total = group.total.saturating_add(row.clicks);
                            group.series.push(point);
                        }
                        _ => groups.push(SeriesGroup {
                            code_id: row.code_id,
                            total: row.clicks,
                            series: vec![point],
                        }),
                    }
                }

                Ok(groups)
            }
        }
    }
}

async fn create_schema(client: &Client) -> Result<(), SinkError> {
    tokio::time::timeout(REQUEST_TIMEOUT, client.query(SCHEMA).execute())
        .await
        .map_err(|_| clickhouse::error::Error::TimedOut)??;
    Ok(())
}

async fn create_schema_when_reachable(client: Client) {
    loop {
        tokio::time::sleep(SCHEMA_RETRY_INTERVAL).await;

        if create_schema(&client).await.is_ok() {
            tracing::info!("analytics backend reachable; schema ready");
            return;
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SinkError {
    #[error(transparent)]
    ClickHouse(#[from] clickhouse::error::Error),
}
