//! Every link of the account in one chart.

use leptos::prelude::*;
use oxid_shared::{OverviewLink, OverviewStats};

use super::{
    chart::{BAR_GAP, CHART_H, CHART_W, EMPTY_MARK, day_axis, day_label, readout, status_line},
    panel::Panel,
    stats::{DEFAULT_WINDOW, RangeTabs, breakdown_view},
};
use crate::{
    api,
    i18n::{Locale, Strings},
};

/// Line colours for the overview, one per link in rank order. Mid-tones chosen to
/// read on both the light and dark background, and exactly eight — the server's
/// `MAX_OVERVIEW_LINKS` — so the index never runs past the palette.
const LINE_COLORS: [&str; 8] = [
    "#d4693a", "#4f9d69", "#4a7fb5", "#b5544a", "#9a6fb0", "#c9a227", "#5aa9a3", "#8a8f98",
];

/// The stacked height of each day: every link's clicks for that index, summed.
///
/// Both the chart and the legend need it — the chart to scale the bars, the
/// legend to name the number under the pointer — and they need the *same* one.
/// Written twice they would drift, and a legend disagreeing with the bar above
/// it is the kind of bug nobody reports because it just looks like a rounding
/// error.
///
/// The axis length comes from the first link rather than from `days`: every
/// link's `clicks` is dense and the same length by contract, and a link's own
/// series is what the chart actually indexes.
fn day_totals(links: &[OverviewLink]) -> Vec<u64> {
    let axis = links.first().map_or(0, |link| link.clicks.len());

    (0..axis)
        .map(|index| {
            links.iter().fold(0_u64, |sum, link| {
                sum.saturating_add(link.clicks.get(index).copied().unwrap_or(0))
            })
        })
        .collect()
}

/// A link's share of one day, in chart units.
///
/// Floored at 1 for any non-zero count so a single click stays a visible sliver
/// on a day somebody else dominates. Rounding it away would show a click that
/// the legend then insists happened.
fn band_height(clicks: u64, max: u64) -> u64 {
    if clicks == 0 {
        return 0;
    }

    clicks
        .saturating_mul(CHART_H)
        .checked_div(max)
        .unwrap_or(0)
        .max(1)
}

/// One stacked bar per day, segmented by link.
///
/// **This was a line per link and the lines hid each other.** Two links with one
/// click on the same day drew the identical path, and the one underneath simply
/// was not there. With up to eight links that is not an edge case: most links
/// carry similar, low traffic, so the collisions are the normal reading. No
/// palette fixes it — two equal values occupy the same pixel whatever colour
/// they are.
///
/// Stacking removes the collision structurally, because a segment sits on top of
/// the one before it rather than over it. It also answers the question this
/// screen is named for: the bar's height is the day's total across every link,
/// and the segments are what made it up.
///
/// What it gives up is comparing two links against each other — only the bottom
/// segment has a common baseline. That is the right trade here, because
/// comparing one link's shape is what the single-link dialog already does well.
///
/// Bars rather than lines for a second reason: these are daily counts, discrete
/// buckets, and a line between two days claims a value at noon that nobody
/// measured. The single-link chart has always drawn bars; this now matches it.
fn overview_chart(
    links: &[OverviewLink],
    aria: &'static str,
    hovered: RwSignal<Option<usize>>,
) -> impl IntoView {
    let axis = links.first().map_or(0, |link| link.clicks.len());

    // The tallest stack, not the busiest single link: the bars are totals now, so
    // scaling to a link's own maximum would push every stack off the top.
    let totals = day_totals(links);
    let max = totals.iter().copied().max().unwrap_or(0).max(1);

    let count = u64::try_from(axis).unwrap_or(0);
    let slot = CHART_W.checked_div(count).unwrap_or(CHART_W);
    let bar_w = slot.saturating_sub(BAR_GAP).max(1);

    let stacks: Vec<_> = (0..axis)
        .map(|index| {
            let offset = u64::try_from(index).unwrap_or(0);
            let x = slot.saturating_mul(offset);
            let empty = totals.get(index).copied().unwrap_or(0) == 0;

            // Walked from the baseline up, each segment starting where the last
            // one ended. `top` carries that running edge; heights are floored at
            // 1 so a single click is a visible sliver rather than a rounded-away
            // nothing on a day someone else dominates.
            let mut top = CHART_H;
            let segments: Vec<_> = links
                .iter()
                .enumerate()
                .filter_map(|(rank, link)| {
                    let clicks = link.clicks.get(index).copied().unwrap_or(0);
                    if clicks == 0 {
                        return None;
                    }

                    let height = band_height(clicks, max);
                    let y = top.saturating_sub(height);
                    top = y;

                    let color = LINE_COLORS.get(rank).copied().unwrap_or("#8a8f98");
                    Some(view! {
                        <rect
                            class="plot-band"
                            x=x.to_string()
                            y=y.to_string()
                            width=bar_w.to_string()
                            height=height.to_string()
                            fill=color
                        ></rect>
                    })
                })
                .collect();

            // A day nobody clicked draws a rule on the baseline rather than
            // nothing, the same as the single-link chart: for a window where most
            // days are quiet, that is the difference between "nobody clicked" and
            // "the chart is broken".
            let blank = empty.then(|| {
                view! {
                    <rect
                        class="plot-bar is-empty"
                        x=x.to_string()
                        y=CHART_H.saturating_sub(EMPTY_MARK).to_string()
                        width=bar_w.to_string()
                        height=EMPTY_MARK.to_string()
                    ></rect>
                }
            });

            view! {
                <g>
                    {segments}
                    {blank}
                    // The full slot, not the bar's width: sized to the bar it
                    // would leave the gap between bars dead, and the legend would
                    // blank out as the pointer crossed it.
                    <rect
                        class="plot-hit"
                        class:is-active=move || hovered.get() == Some(index)
                        x=x.to_string()
                        y="0"
                        width=slot.max(1).to_string()
                        height=CHART_H.to_string()
                        on:mouseenter=move |_| hovered.set(Some(index))
                    ></rect>
                </g>
            }
        })
        .collect();

    view! {
        <svg
            class="plot"
            viewBox=format!("0 0 {CHART_W} {CHART_H}")
            preserveAspectRatio="none"
            role="img"
            aria-label=aria
            // Same reason as the single-link chart: a per-column `mouseleave`
            // fires as the pointer crosses into the next one, blanking the legend
            // for a frame on every boundary.
            on:mouseleave=move |_| hovered.set(None)
        >
            <line class="plot-grid" x1="0" y1="24" x2=CHART_W.to_string() y2="24" />
            <line class="plot-grid" x1="0" y1="48" x2=CHART_W.to_string() y2="48" />
            <line class="plot-grid" x1="0" y1="72" x2=CHART_W.to_string() y2="72" />
            {stacks}
            <line
                class="plot-base"
                x1="0"
                y1=CHART_H.to_string()
                x2=CHART_W.to_string()
                y2=CHART_H.to_string()
            />
        </svg>
    }
}

/// The legend, doubling as the hover readout.
///
/// With no day hovered each row shows the link's total over the window; hovering a
/// day swaps every row to that day's exact count, under a heading naming the day.
/// One structure rather than a floating tooltip: a tooltip positioned over a
/// stretched viewBox is fiddly, and the numbers are more readable in a fixed place
/// than chasing the pointer.
fn overview_legend(
    links: &[OverviewLink],
    days: &[String],
    strings: &'static Strings,
    hovered: RwSignal<Option<usize>>,
) -> impl IntoView {
    let items: Vec<_> = links
        .iter()
        .enumerate()
        .map(|(rank, link)| {
            let color = LINE_COLORS.get(rank).copied().unwrap_or("#8a8f98");
            let code = link.code.clone();
            let total = link.total;
            let clicks = link.clicks.clone();
            view! {
                <li class="legend-item">
                    <svg class="legend-swatch" viewBox="0 0 10 10" aria-hidden="true">
                        <rect width="10" height="10" rx="2" fill=color></rect>
                    </svg>
                    <span class="legend-code">{code}</span>
                    <span class="legend-total">
                        {move || {
                            hovered
                                .get()
                                .map_or_else(
                                    || total.to_string(),
                                    |index| clicks.get(index).copied().unwrap_or(0).to_string(),
                                )
                        }}
                    </span>
                </li>
            }
        })
        .collect();

    let days = days.to_owned();

    // The stacked height, so the sentence names the same number the bar draws.
    // It used to stop at the date, which left the one figure the chart is built
    // around readable only by eye.
    let totals = day_totals(links);

    view! {
        <div class="trace-wrap">
            <span class="trace">
                {move || {
                    hovered
                        .get()
                        .and_then(|index| {
                            days.get(index)
                                .map(|iso| {
                                    format!(
                                        "{} · {} {}",
                                        day_label(iso),
                                        totals.get(index).copied().unwrap_or(0),
                                        strings.stats_day_clicks,
                                    )
                                })
                        })
                }}
            </span>
            <ul class="legend">{items}</ul>
        </div>
    }
}

/// The aggregate dashboard: every one of the account's links on one axis. Opened
/// from the list header, it shares the per-link dialog's window switch and its
/// no-flash refetch.
#[component]
pub(super) fn OverviewChart(open: RwSignal<bool>, locale: Signal<Locale>) -> impl IntoView {
    let days = RwSignal::new(DEFAULT_WINDOW);
    let data = RwSignal::new(None::<OverviewStats>);
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    // Which day column the pointer is over, `None` when it is off the chart. The
    // legend reads it to swap totals for that day's exact counts.
    let hovered = RwSignal::new(None::<usize>);

    let load = Action::new_local(move |days: &u32| {
        let days = *days;
        async move {
            loading.set(true);
            failed.set(false);
            match api::overview(days).await {
                Ok(payload) => data.set(Some(payload)),
                Err(error) => {
                    leptos::logging::warn!("could not load overview: {error}");
                    failed.set(true);
                }
            }
            loading.set(false);
        }
    });

    // Fetches while the panel is open, and refetches on a window change under the
    // current chart. Closing reads `open` as false and bails.
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        // A day index only means anything against the axis it came from, and a
        // different window is a different axis.
        hovered.set(None);
        load.dispatch(days.get());
    });

    view! {
        <Show when=move || open.get()>
            <Panel
                wide=true
                eyebrow=Signal::derive(move || {
                    locale.get().strings().vault_account_title.to_owned()
                })
                title=Signal::derive(move || locale.get().strings().overview_title.to_owned())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| open.set(false))
            >

                <RangeTabs days=days />

                <div class="panel-body" class:is-loading=move || loading.get()>
                    {move || {
                        let strings = locale.get().strings();
                        if let Some(payload) = data.get() {
                            if payload.links.is_empty() {
                                return view! {
                                    <p class="status">{strings.stats_empty}</p>
                                }
                                    .into_any();
                            }
                            return view! {
                                // The same figures the single-link dialog opens
                                // with. This screen had none of them, which left
                                // the more informative of the two answering fewer
                                // questions than the narrower one.
                                {readout(payload.total, payload.unique, strings)}
                                {overview_chart(&payload.links, strings.overview_title, hovered)}
                                {day_axis(&payload.days, hovered)}
                                {overview_legend(&payload.links, &payload.days, strings, hovered)}
                                {breakdown_view(&payload.breakdown, strings)}
                            }
                                .into_any();
                        }

                        status_line(locale.get(), failed.get()).into_any()
                    }}
                </div>
            </Panel>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{OverviewLink, band_height, day_totals};
    use crate::account::chart::CHART_H;

    fn link(code: &str, clicks: &[u64]) -> OverviewLink {
        OverviewLink {
            code: code.to_owned(),
            alias: None,
            total: clicks.iter().copied().sum(),
            clicks: clicks.to_vec(),
        }
    }

    /// The case the chart was rewritten for. Two links with one click on the
    /// same day used to draw the identical line and one of them vanished;
    /// stacked, that day is worth two and both segments are on screen.
    #[test]
    fn a_day_two_links_share_sums_instead_of_hiding_one() {
        let links = [link("aaa", &[0, 1, 0]), link("bbb", &[0, 1, 0])];

        assert_eq!(day_totals(&links), vec![0, 2, 0]);
    }

    #[test]
    fn totals_follow_the_axis_even_when_a_link_is_silent() {
        let links = [link("aaa", &[3, 0, 1]), link("bbb", &[0, 0, 0])];

        assert_eq!(day_totals(&links), vec![3, 0, 1]);
    }

    #[test]
    fn no_links_means_no_axis() {
        assert_eq!(day_totals(&[]), Vec::<u64>::new());
    }

    /// A short series must not read values off the end of the axis. The lints
    /// deny indexing here, and this is why: the contract says every link is the
    /// same length, and a chart is not the place to find out it was broken.
    #[test]
    fn a_short_series_counts_as_zero_rather_than_panicking() {
        let links = [link("aaa", &[1, 1, 1]), link("bbb", &[5])];

        assert_eq!(day_totals(&links), vec![6, 1, 1]);
    }

    #[test]
    fn a_full_day_fills_the_plot_and_half_fills_half() {
        assert_eq!(band_height(10, 10), CHART_H);
        assert_eq!(band_height(5, 10), CHART_H / 2);
    }

    /// One click on a day someone else dominates rounds to zero by arithmetic.
    /// Drawing nothing would deny a click the legend goes on to report, so the
    /// band is floored at one unit.
    #[test]
    fn a_single_click_stays_visible_under_a_busy_day() {
        assert_eq!(band_height(1, 10_000), 1);
    }

    #[test]
    fn no_clicks_draws_nothing() {
        assert_eq!(band_height(0, 10), 0);
        assert_eq!(band_height(0, 0), 0);
    }
}
