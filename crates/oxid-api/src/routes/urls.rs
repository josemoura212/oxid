//! The signed-in owner's links.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::StatusCode,
};
use oxid_shared::{
    ClickBreakdown, ClickPoint, ClickSlice, ClickStats, ImportRequest, ImportResponse, LinkPage,
    MAX_IMPORT, OverviewLink, OverviewStats, OwnedLink, UpdateLinkRequest,
};
use serde::Deserialize;
use sqlx::types::chrono::{DateTime, Utc};

use super::{code_id, named_url, shortcode, shorten::validate};
use crate::{
    analytics::{self, DateRange, SeriesGroup, SinkError, TimePoint},
    auth::Session,
    error::AppError,
    repo::{self, NameTarget},
    state::AppState,
};

/// Page size ceiling. A client asking for more gets this — the limit exists to
/// bound one query's work, so honouring a larger request would defeat it.
const MAX_LIMIT: i64 = 100;
const DEFAULT_LIMIT: i64 = 20;

/// The dashboard offers 7/14/21/28-day windows; the data only lives 30 days
/// (the ClickHouse TTL), so anything longer is clamped to that.
const DEFAULT_STATS_DAYS: i64 = 7;
const MAX_STATS_DAYS: i64 = 30;

/// Seconds in a day, for the overview's day grid.
const DAY_SECONDS: i64 = 86_400;

/// How many of an owner's codes the overview pulls from Postgres — the size of
/// the `IN` list the ClickHouse queries then build. The breakdown repeats that
/// list three times in one statement, and ClickHouse refuses a query over 256 KiB.
const MAX_OVERVIEW_FETCH: i64 = 5_000;

/// How many rows each ranked list shows. Five is what fits beside a chart
/// without the lists becoming the screen; the tail is not interesting anyway,
/// since a shortener's traffic concentrates hard.
const MAX_BREAKDOWN: u8 = 5;

/// How many lines the overview chart actually draws, the busiest first. Beyond a
/// handful a multi-line chart stops being readable, so the rest are folded away
/// rather than crammed on.
const MAX_OVERVIEW_LINKS: u8 = 8;

/// The window a `days` count maps to: from the start of the day `days` ago until now.
///
/// The chart draws one bar per day, so starting mid-day would leave the first bar
/// short of the clicks that day had.
///
/// The clamp upstream keeps `days` within the 30-day TTL, so the second
/// arithmetic never overflows: at most 30 days of them.
fn window(days: i64) -> DateRange {
    let to = Utc::now();
    let start = to
        .timestamp()
        .saturating_sub(days.saturating_mul(DAY_SECONDS));
    let from = DateTime::from_timestamp(day_start(start), 0).unwrap_or(to);
    DateRange { from, to }
}

const fn day_start(ts: i64) -> i64 {
    ts.saturating_sub(ts.rem_euclid(DAY_SECONDS))
}

#[derive(Debug, Deserialize)]
pub(super) struct Pagination {
    /// Opaque to the client: `<rfc3339>|<code>`. Encoding both halves is what
    /// makes the cursor total — `created_at` alone is not unique, and two links
    /// created in the same instant would straddle the page boundary with one of
    /// them never appearing.
    cursor: Option<String>,
    limit: Option<i64>,
}

fn parse_cursor(raw: &str) -> Result<(DateTime<Utc>, i64), AppError> {
    let invalid = || AppError::InvalidInput("cursor is not valid");

    let (at, code) = raw.split_once('|').ok_or_else(invalid)?;

    let created_at = DateTime::parse_from_rfc3339(at)
        .map_err(|_| invalid())?
        .with_timezone(&Utc);

    let id = code_id(code).map_err(|_| invalid())?;

    Ok((created_at, id))
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    session: Session,
    Query(params): Query<Pagination>,
) -> Result<Json<LinkPage>, AppError> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let cursor = params.cursor.as_deref().map(parse_cursor).transpose()?;

    // One extra row, purely to learn whether another page exists. Answering
    // that with a second `COUNT(*)` query would double the work on every page
    // of a table this design expects to be very large.
    let fetch = limit.saturating_add(1);
    let mut rows = repo::list_owned(&state.db_pool, session.user_id, cursor, fetch).await?;

    let has_more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    if has_more {
        rows.pop();
    }

    let links = rows
        .into_iter()
        .map(|row| owned_link(&state.base_url, row))
        .collect::<Result<Vec<_>, _>>()?;

    // Built from the last row actually returned, so it points at the boundary
    // the client has seen rather than at the row that was peeked and dropped.
    let next_cursor = has_more
        .then(|| links.last())
        .flatten()
        .map(|last| format!("{}|{}", last.created_at, last.code));

    Ok(Json(LinkPage { links, next_cursor }))
}

fn owned_link(base_url: &str, row: repo::OwnedCode) -> Result<OwnedLink, AppError> {
    let code = shortcode(row.code_id)?;

    Ok(OwnedLink {
        short_url: short_url(base_url, &code, row.host.as_deref(), row.alias.as_deref()),
        code,
        long_url: row.long_url,
        created_at: row.created_at.to_rfc3339(),
        alias: row.alias,
        url_changed_at: row.url_changed_at.map(|at| at.to_rfc3339()),
    })
}

fn short_url(base_url: &str, code: &str, host: Option<&str>, alias: Option<&str>) -> String {
    match (host, alias) {
        (Some(host), Some(alias)) => named_url(host, alias),
        _ => format!("{}/{code}", base_url.trim_end_matches('/')),
    }
}

/// Points one of the caller's named links at another URL.
///
/// A generated code, somebody else's link and a missing one all answer the same
/// 404.
pub(super) async fn retarget(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(code): Path<String>,
    payload: Result<Json<UpdateLinkRequest>, JsonRejection>,
) -> Result<Json<OwnedLink>, AppError> {
    let Json(payload) = payload.map_err(|err| AppError::InvalidBody(err.body_text()))?;
    let url = validate(&payload.url)?;
    let code_id = code_id(&code)?;

    let url_id = repo::upsert_url(&state.db_pool, url.as_str()).await?;
    let row = repo::retarget_alias(&state.db_pool, session.user_id, code_id, url_id)
        .await?
        .ok_or(AppError::NotFound)?;

    // Database first, then the cache: the other order would let a redirect in
    // between cache the old destination again.
    if let (Some(host), Some(alias)) = (&row.host, &row.alias) {
        let target = NameTarget {
            code_id,
            long_url: row.long_url.clone(),
        };
        state.cache.set_name(host, alias, &target).await;
    }

    Ok(Json(owned_link(&state.base_url, row)?))
}

/// Removes one of the caller's named links. The name is free again afterwards.
pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(code): Path<String>,
) -> Result<StatusCode, AppError> {
    let (host, alias) = repo::delete_alias(&state.db_pool, session.user_id, code_id(&code)?)
        .await?
        .ok_or(AppError::NotFound)?;

    state.cache.forget_name(&host, &alias).await;

    Ok(StatusCode::NO_CONTENT)
}

/// Claims a batch of URLs for the signed-in account.
///
/// One request rather than one `POST /v1/shorten` per link, and that is the
/// point: past its burst the write limit gives back one request every few
/// seconds, so a browser replaying a list of fifty would fail halfway — leaving
/// an import that half happened, which is worse than one that did not.
///
/// Invalid URLs are counted, not rejected as a whole. The list comes from this
/// browser's own history and may hold something the current validation no longer
/// accepts; failing the batch would strand every good entry behind one bad one.
pub(super) async fn import(
    State(state): State<Arc<AppState>>,
    session: Session,
    payload: Result<Json<ImportRequest>, JsonRejection>,
) -> Result<Json<ImportResponse>, AppError> {
    let Json(body) = payload.map_err(|err| AppError::InvalidBody(err.body_text()))?;

    if body.urls.len() > MAX_IMPORT {
        return Err(AppError::InvalidInput("too many urls in one import"));
    }

    let mut imported = 0usize;
    let mut rejected = 0usize;

    for raw in &body.urls {
        let Ok(url) = validate(raw) else {
            rejected = rejected.saturating_add(1);
            continue;
        };

        let long_url = url.as_str();
        let url_id = repo::upsert_url(&state.db_pool, long_url).await?;
        let code_id = repo::upsert_code(&state.db_pool, url_id, Some(session.user_id)).await?;

        let code = shortcode(code_id)?;

        // Warm on write, same reasoning as `shorten`: whoever just imported a
        // list is about to look at it. Always owned — an import claims the code
        // for the signed-in account.
        state.cache.set_url(&code, long_url, true).await;

        imported = imported.saturating_add(1);
    }

    Ok(Json(ImportResponse { imported, rejected }))
}

#[derive(Debug, Deserialize)]
pub(super) struct StatsQuery {
    days: Option<i64>,
}

/// Click analytics for one of the caller's codes.
///
/// The code has to belong to the caller, and a code that does not — whether it
/// exists under someone else or not at all — answers the same 404. Returning a
/// different status for "exists but not yours" would let one account probe which
/// codes another owns.
pub(super) async fn stats(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(code): Path<String>,
    Query(query): Query<StatsQuery>,
) -> Result<Json<ClickStats>, AppError> {
    let code_id = code_id(&code)?;

    if !repo::owns_code(&state.db_pool, code_id, session.user_id).await? {
        return Err(AppError::NotFound);
    }

    let days = query
        .days
        .unwrap_or(DEFAULT_STATS_DAYS)
        .clamp(1, MAX_STATS_DAYS);
    let range = window(days);

    let summary = state
        .clicks
        .summary(&[code_id], range)
        .await
        .map_err(|err| analytics_failed(&err))?;

    // Densified onto the day grid, exactly like the overview. The query returns
    // only the days that had clicks, so a link clicked once would otherwise arrive
    // as a single point and draw as one bar spanning the whole window — a chart
    // that reads as "every day was busy". A day with no clicks is a zero.
    let grid = day_grid(range);
    let series = grid
        .iter()
        .zip(align_to_grid(&grid, &summary.series))
        .map(|(ts, clicks)| ClickPoint {
            at: iso_day(*ts),
            clicks,
        })
        .collect();

    // Sequential rather than concurrent on purpose: both hit the same ClickHouse,
    // and the node running it also runs Postgres, Redis, the API replicas and the
    // front end. Two queries racing buy milliseconds on a dashboard nobody is
    // holding a stopwatch to, and cost a second connection on a machine with none
    // to spare.
    let breakdown = state
        .clicks
        .breakdown(&[code_id], range, MAX_BREAKDOWN)
        .await
        .map_err(|err| analytics_failed(&err))?;

    Ok(Json(ClickStats {
        total: summary.total,
        unique: summary.unique,
        series,
        breakdown: ClickBreakdown {
            bots: breakdown.bots,
            countries: slices(breakdown.countries),
            devices: slices(breakdown.devices),
            referrers: slices(breakdown.referrers),
        },
    }))
}

/// The client gets a fixed message, so the cause has to be written down here.
fn analytics_failed(err: &SinkError) -> AppError {
    tracing::error!(%err, "failed to read analytics");
    AppError::Internal("failed to read analytics")
}

/// The wire shape of a ranked list. A function rather than three inline `map`s,
/// which is all this saves — but the three would have been identical, and the
/// duplication detector is right that identical is worth naming.
fn slices(rows: Vec<analytics::Slice>) -> Vec<ClickSlice> {
    rows.into_iter()
        .map(|row| ClickSlice {
            value: row.value,
            clicks: row.clicks,
        })
        .collect()
}

/// The aggregate screen: every one of the caller's links on one shared day axis.
///
/// Owner-scoped by construction, not by a check: it reads only its own codes from
/// Postgres and asks ClickHouse about exactly those, so unlike [`stats`] there is
/// no foreign id to guard and nothing another account could probe.
pub(super) async fn overview(
    State(state): State<Arc<AppState>>,
    session: Session,
    Query(query): Query<StatsQuery>,
) -> Result<Json<OverviewStats>, AppError> {
    let days = query
        .days
        .unwrap_or(DEFAULT_STATS_DAYS)
        .clamp(1, MAX_STATS_DAYS);
    let range = window(days);

    // The shared x-axis, dense from the window's first day to its last. Built
    // once so a day nobody clicked is a zero in every line rather than a gap one
    // line has and another does not.
    let grid = day_grid(range);
    let days_iso: Vec<String> = grid.iter().map(|ts| iso_day(*ts)).collect();

    let owned =
        repo::list_owned_code_ids(&state.db_pool, session.user_id, MAX_OVERVIEW_FETCH).await?;

    if owned.is_empty() {
        return Ok(Json(OverviewStats {
            days: days_iso,
            total: 0,
            unique: 0,
            links: Vec::new(),
            breakdown: ClickBreakdown::default(),
        }));
    }

    let code_ids: Vec<i64> = owned.iter().map(|link| link.code_id).collect();
    let groups = state
        .clicks
        .overview(&code_ids, range, MAX_OVERVIEW_LINKS)
        .await
        .map_err(|err| analytics_failed(&err))?;

    // Sequential for the same reason as `stats`: three queries racing buy
    // milliseconds on a dashboard nobody is holding a stopwatch to, and cost
    // connections on a node that runs everything else too.
    let summary = state
        .clicks
        .summary(&code_ids, range)
        .await
        .map_err(|err| analytics_failed(&err))?;

    let breakdown = state
        .clicks
        .breakdown(&code_ids, range, MAX_BREAKDOWN)
        .await
        .map_err(|err| analytics_failed(&err))?;

    // Only the series are cut to what the chart carries: the totals above have to
    // count every link.
    let links = overview_links(&state.base_url, groups, &owned, &grid)?;

    Ok(Json(OverviewStats {
        days: days_iso,
        total: summary.total,
        unique: summary.unique,
        links,
        breakdown: ClickBreakdown {
            bots: breakdown.bots,
            countries: slices(breakdown.countries),
            devices: slices(breakdown.devices),
            referrers: slices(breakdown.referrers),
        },
    }))
}

/// The chart's lines, busiest first.
fn overview_links(
    base_url: &str,
    mut groups: Vec<SeriesGroup>,
    owned: &[repo::OwnedId],
    grid: &[i64],
) -> Result<Vec<OverviewLink>, AppError> {
    groups.sort_by_key(|group| std::cmp::Reverse(group.total));

    groups
        .into_iter()
        .map(|group| {
            let code = shortcode(group.code_id)?;
            let link = owned.iter().find(|link| link.code_id == group.code_id);
            let host = link.and_then(|link| link.host.as_deref());
            let alias = link.and_then(|link| link.alias.as_deref());

            Ok(OverviewLink {
                short_url: short_url(base_url, &code, host, alias),
                code,
                total: group.total,
                clicks: align_to_grid(grid, &group.series),
            })
        })
        .collect()
}

/// One day-start as RFC 3339 — the wire format both dashboards use for the axis.
///
/// A timestamp the calendar cannot represent renders empty rather than panicking.
/// It cannot happen for a window bounded by `now`, but the total form costs a line.
fn iso_day(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0).map_or_default(|at| at.to_rfc3339())
}

/// Aligns a sparse daily series onto `grid`, every missing day filled with zero.
///
/// Both dashboards need this and for the same reason: ClickHouse returns only the
/// days that had clicks, and a series with holes cannot be drawn against a shared
/// axis by index. Living in one place means the invariant the tests assert — one
/// entry per grid day, in grid order — has a single implementation to hold it.
fn align_to_grid(grid: &[i64], series: &[TimePoint]) -> Vec<u64> {
    let by_day: HashMap<i64, u64> = series
        .iter()
        .map(|point| (point.at.timestamp(), point.clicks))
        .collect();

    grid.iter()
        .map(|ts| by_day.get(ts).copied().unwrap_or(0))
        .collect()
}

/// The window's day-start timestamps, oldest first — the axis every line shares.
///
/// Whole-number and saturating: `rem_euclid` floors to the day with a positive
/// divisor that cannot panic, and the loop is bounded by the 30-day clamp, so at
/// most 31 entries ever land here.
fn day_grid(range: DateRange) -> Vec<i64> {
    let start = day_start(range.from.timestamp());
    let end = day_start(range.to.timestamp());

    let mut grid = Vec::new();
    let mut at = start;
    while at <= end {
        grid.push(at);
        at = at.saturating_add(DAY_SECONDS);
    }
    grid
}

#[cfg(test)]
mod tests {
    use sqlx::types::chrono::{TimeZone, Utc};

    use super::{
        DAY_SECONDS, DateRange, SeriesGroup, TimePoint, align_to_grid, day_grid, iso_day,
        overview_links, repo, window,
    };

    fn at(y: i32, m: u32, d: u32, h: u32) -> sqlx::types::chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    /// The axis is inclusive at both ends and one entry per day, which is what
    /// makes the front's index-for-index alignment correct. A 7-day window covers
    /// 8 day-starts: seven days back, plus today.
    #[test]
    fn the_grid_is_dense_and_inclusive() {
        let grid = day_grid(DateRange {
            from: at(2026, 7, 23, 13),
            to: at(2026, 7, 30, 9),
        });

        assert_eq!(grid.len(), 8);
        assert_eq!(grid.first().copied(), Some(at(2026, 7, 23, 0).timestamp()));
        assert_eq!(grid.last().copied(), Some(at(2026, 7, 30, 0).timestamp()));

        // Every step is exactly a day, so no bucket can land between two entries.
        for pair in grid.windows(2) {
            let (a, b) = (pair.first().copied(), pair.get(1).copied());
            assert_eq!(
                b.zip(a).map(|(b, a)| b.saturating_sub(a)),
                Some(DAY_SECONDS)
            );
        }
    }

    /// Both ends inside one day collapse to that single day rather than to an
    /// empty axis — an empty one would give the front nothing to draw against.
    #[test]
    fn a_single_day_window_has_one_entry() {
        let grid = day_grid(DateRange {
            from: at(2026, 7, 30, 1),
            to: at(2026, 7, 30, 23),
        });

        assert_eq!(grid, vec![at(2026, 7, 30, 0).timestamp()]);
    }

    #[test]
    fn a_named_link_keeps_its_domain_in_the_overview() {
        let group = SeriesGroup {
            code_id: 7,
            total: 3,
            series: Vec::new(),
        };
        let owned = [repo::OwnedId {
            code_id: 7,
            host: Some("go.example.com".to_owned()),
            alias: Some("natal".to_owned()),
        }];

        let links = overview_links("https://oxid.uk/", vec![group], &owned, &[]).unwrap();

        assert_eq!(links[0].short_url, "https://go.example.com/natal");
    }

    #[test]
    fn the_window_holds_the_requested_days_whole() {
        let range = window(7);
        let span = range.to.timestamp().saturating_sub(range.from.timestamp());

        assert_eq!(range.from.timestamp().rem_euclid(DAY_SECONDS), 0);
        assert!((7 * DAY_SECONDS..8 * DAY_SECONDS).contains(&span));
    }

    /// The invariant both dashboards rest on: one entry per grid day, in grid
    /// order, gaps filled with zero. Without it the front's index-for-index
    /// alignment silently attributes a click to the wrong day.
    #[test]
    fn alignment_fills_the_gaps_and_keeps_the_order() {
        let grid = day_grid(DateRange {
            from: at(2026, 7, 27, 0),
            to: at(2026, 7, 30, 0),
        });
        assert_eq!(grid.len(), 4);

        // Clicks on the second and fourth days only, and deliberately out of
        // order — the query sorts, but the alignment must not depend on it.
        let series = vec![
            TimePoint {
                at: at(2026, 7, 30, 0),
                clicks: 5,
            },
            TimePoint {
                at: at(2026, 7, 28, 0),
                clicks: 2,
            },
        ];

        assert_eq!(align_to_grid(&grid, &series), vec![0, 2, 0, 5]);
    }

    /// A day outside the window is dropped rather than shifted onto a neighbour.
    #[test]
    fn alignment_ignores_days_off_the_grid() {
        let grid = day_grid(DateRange {
            from: at(2026, 7, 29, 0),
            to: at(2026, 7, 30, 0),
        });

        let series = vec![
            TimePoint {
                at: at(2026, 7, 1, 0),
                clicks: 99,
            },
            TimePoint {
                at: at(2026, 7, 30, 0),
                clicks: 1,
            },
        ];

        assert_eq!(align_to_grid(&grid, &series), vec![0, 1]);
    }

    #[test]
    fn a_day_start_renders_as_rfc_3339() {
        assert_eq!(
            iso_day(at(2026, 7, 30, 0).timestamp()),
            "2026-07-30T00:00:00+00:00"
        );
    }
}
