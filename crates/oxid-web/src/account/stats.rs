//! One link's analytics.

use leptos::prelude::*;
use oxid_shared::{ClickBreakdown, ClickSlice, ClickStats, OwnedLink};

use super::{
    chart::{chart, day_axis, day_readout, readout, status_line},
    panel::Panel,
};
use crate::{
    api,
    i18n::{Locale, Strings},
};

/// The windows the range tabs offer. Every one sits inside the 30-day ClickHouse
/// TTL, so none of them ever asks for a stretch the server has already dropped.
const STATS_WINDOWS: [u32; 4] = [7, 14, 21, 28];
pub(super) const DEFAULT_WINDOW: u32 = 7;

/// The per-link analytics dialog: total, unique, a window switch, and the daily
/// bars. One instance for the whole list — `active` names the open link, or
/// `None` when the dialog is shut.
#[component]
pub(super) fn LinkStats(
    active: RwSignal<Option<OwnedLink>>,
    locale: Signal<Locale>,
) -> impl IntoView {
    let days = RwSignal::new(DEFAULT_WINDOW);
    // The last payload that came back, kept across window switches: a range change
    // refetches, but the old chart stays on screen until the new one arrives
    // rather than flashing an empty "loading" in between. Cleared only when the
    // open link changes, where a fresh context earns a fresh load.
    let stats = RwSignal::new(None::<ClickStats>);
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    // Which link `stats` currently describes, so the effect can tell a window
    // change (keep the chart) from a link change (drop it).
    let shown = RwSignal::new(None::<String>);
    // The day column under the pointer, read by the bars and the readout below.
    let hovered = RwSignal::new(None::<usize>);

    let load = Action::new_local(move |(code, days): &(String, u32)| {
        let code = code.clone();
        let days = *days;
        async move {
            loading.set(true);
            failed.set(false);
            match api::link_stats(&code, days).await {
                Ok(payload) => stats.set(Some(payload)),
                Err(error) => {
                    leptos::logging::warn!("could not load link stats: {error}");
                    // The old numbers, if any, stay — a failed refresh should not
                    // wipe what was already read.
                    failed.set(true);
                }
            }
            loading.set(false);
        }
    });

    // Re-runs whenever the open link or the window changes, which is exactly when
    // the numbers on screen have gone stale. Closing sets `active` to `None` and
    // the guard bails, so shutting the dialog fires no request.
    Effect::new(move |_| {
        let Some(link) = active.get() else {
            shown.set(None);
            return;
        };

        // A day index only means anything against the axis it came from, and both
        // a new link and a new window are a new axis.
        hovered.set(None);

        // A different link than the one on screen: drop its chart so it does not
        // flash under the new one. A mere window change leaves `stats` in place.
        if shown.get_untracked().as_deref() != Some(link.code.as_str()) {
            shown.set(Some(link.code.clone()));
            stats.set(None);
        }

        load.dispatch((link.code, days.get()));
    });

    view! {
        <Show when=move || active.get().is_some()>
            <Panel
                wide=true
                eyebrow=Signal::derive(move || locale.get().strings().stats_title.to_owned())
                title=Signal::derive(move || {
                    active.get().map_or_default(|link| link.code)
                })
                sub=Signal::derive(move || {
                    active
                        .get()
                        .map_or_default(|link| crate::app::strip_scheme(&link.long_url).to_owned())
                })
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| active.set(None))
            >

                <RangeTabs days=days />

                <div class="panel-body" class:is-loading=move || loading.get()>
                    {move || {
                        let strings = locale.get().strings();
                        // A payload on screen wins over every transient state: a
                        // window switch refetches under it without a flash, and a
                        // failed refresh keeps the last good numbers.
                        if let Some(payload) = stats.get() {
                            if payload.total == 0 {
                                return view! {
                                    <p class="status">{strings.stats_empty}</p>
                                }
                                    .into_any();
                            }
                            let axis: Vec<String> = payload
                                .series
                                .iter()
                                .map(|point| point.at.clone())
                                .collect();

                            return view! {
                                {readout(payload.total, payload.unique, strings)}
                                {chart(&payload.series, strings.stats_title, hovered)}
                                {day_axis(&axis, hovered)}
                                {day_readout(&payload.series, strings, hovered)}
                                {breakdown_view(&payload.breakdown, strings)}
                            }
                                .into_any();
                        }

                        // Nothing read yet for this link: the only time the empty
                        // states show, since after that a payload stays put.
                        status_line(locale.get(), failed.get()).into_any()
                    }}
                </div>
            </Panel>
        </Show>
    }
}

/// One ranked list — a heading and its rows, each with a bar sized against the
/// busiest row.
///
/// The bar is a plain `div` width, not a chart: the values are already sorted, so
/// the bar exists to make the ratio between first and fifth readable at a glance
/// rather than to be measured. `None` for an empty list, so the caller can leave
/// the column out instead of rendering an empty heading.
fn ranked_list(title: &'static str, rows: &[ClickSlice], empty: Option<&'static str>) -> AnyView {
    if rows.is_empty() {
        return empty.map_or_else(
            || ().into_any(),
            |message| {
                view! {
                    <div>
                        <h3 class="rank-title">{title}</h3>
                        <p class="note">{message}</p>
                    </div>
                }
                .into_any()
            },
        );
    }

    let max = rows.iter().map(|row| row.clicks).max().unwrap_or(0).max(1);

    let items: Vec<_> = rows
        .iter()
        .map(|row| {
            // Percentage of the busiest row, floored — whole-number arithmetic,
            // like the charts, and a zero-width bar is simply not drawn.
            let width = row.clicks.saturating_mul(100).checked_div(max).unwrap_or(0);
            // Two owned copies: the attribute and the text node each take one, and
            // a referrer host is short enough that cloning it is cheaper than
            // threading a shared handle through the view macro.
            let value = row.value.clone();
            let title = row.value.clone();
            let clicks = row.clicks.to_string();

            // The measure is a rule *under* the label, not a fill behind it.
            // Behind the text it read as a selection highlight — the eye saw
            // "this row is picked" rather than "this row is bigger".
            view! {
                <li class="rank-row">
                    <span class="rank-line">
                        <span class="rank-value" title=title>{value}</span>
                        <span class="rank-count">{clicks}</span>
                    </span>
                    <span class="rank-measure">
                        <span style=format!("width:{width}%")></span>
                    </span>
                </li>
            }
        })
        .collect();

    view! {
        <div>
            <h3 class="rank-title">{title}</h3>
            <ul class="rank-list">{items}</ul>
        </div>
    }
    .into_any()
}

/// The three ranked lists under a link's chart, plus the bot count.
///
/// The bot line is shown even at zero-ish volumes on purpose. For a shortener the
/// crawlers are not noise — a link pasted into a group chat is fetched by the
/// platform before anyone opens it — so a total that excludes them needs the
/// exclusion visible, or the lists look like they disagree with the total.
pub(super) fn breakdown_view(
    breakdown: &ClickBreakdown,
    strings: &'static Strings,
) -> impl IntoView {
    // A plain `if`, not `<Show>`: this whole view is rebuilt when a payload
    // arrives, so there is nothing here to react to. `<Show>` would also have to
    // be written around the comparison, because `>` inside the view macro closes
    // the tag it is in.
    let bots = if breakdown.bots > 0 {
        let count = breakdown.bots;
        let unit = if count == 1 {
            strings.bots_excluded_one
        } else {
            strings.bots_excluded_many
        };
        view! { <p class="footnote">{format!("{count} {unit}")}</p> }.into_any()
    } else {
        ().into_any()
    };

    view! {
        <div class="ranks">
            {ranked_list(strings.top_countries, &breakdown.countries, None)}
            {ranked_list(strings.top_devices, &breakdown.devices, None)}
            {ranked_list(
                strings.top_referrers,
                &breakdown.referrers,
                Some(strings.direct_traffic),
            )}
        </div>

        {bots}
    }
}

/// The 7/14/21/28-day switch, shared by both analytics screens.
///
/// Extracted rather than repeated: the two dialogs offer the same windows for the
/// same reason (the 30-day TTL), so a change to the set belongs in one place.
#[component]
pub(super) fn RangeTabs(days: RwSignal<u32>) -> impl IntoView {
    view! {
        <div class="segment" role="tablist">
            {STATS_WINDOWS
                .into_iter()
                .map(|window| {
                    view! {
                        <button
                            class="segment-option"
                            class:active=move || days.get() == window
                            type="button"
                            role="tab"
                            aria-selected=move || {
                                if days.get() == window { "true" } else { "false" }
                            }
                            on:click=move |_| days.set(window)
                        >
                            {format!("{window}d")}
                        </button>
                    }
                })
                .collect::<Vec<_>>()}
        </div>
    }
}
