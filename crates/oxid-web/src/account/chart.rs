//! The daily bars and the pieces both dashboards draw around them.

use leptos::prelude::*;
use oxid_shared::ClickPoint;

use crate::i18n::{Locale, Strings};

/// The SVG coordinate space the bars are drawn in. The element itself is sized by
/// CSS; these only fix the units, so the maths stays in whole numbers and the
/// aspect ratio is stretched to fill whatever width the dialog gives it.
pub(super) const CHART_W: u64 = 320;
pub(super) const CHART_H: u64 = 96;
/// Gap carved out of each day's slot, so neighbouring bars do not touch.
pub(super) const BAR_GAP: u64 = 3;

/// Height of the rule a zero-click day draws on the baseline.
pub(super) const EMPTY_MARK: u64 = 2;

/// One `<rect>` per day, each scaled against the busiest day in the window.
///
/// The series arrives dense — one point per day, gaps filled with zeros — so each
/// bar owns an equal slot and a quiet day is a visible gap rather than a bar the
/// neighbours absorb.
///
/// All whole-number and saturating: the lints deny bare `/` and `*` here as much
/// as anywhere, and a chart is no reason to reach for `unwrap`. Each day also gets
/// a transparent full-height column so hovering anywhere in it — not just on a
/// one-pixel bar for a quiet day — reports the day through `hovered`.
pub(super) fn chart(
    series: &[ClickPoint],
    aria: &'static str,
    hovered: RwSignal<Option<usize>>,
) -> impl IntoView {
    let max = series.iter().map(|point| point.clicks).max().unwrap_or(0);
    let count = u64::try_from(series.len()).unwrap_or(0);
    let slot = CHART_W.checked_div(count).unwrap_or(CHART_W);
    let bar_w = slot.saturating_sub(BAR_GAP).max(1);

    let bars: Vec<_> = series
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let offset = u64::try_from(index).unwrap_or(0);
            let x = slot.saturating_mul(offset);
            let height = point
                .clicks
                .saturating_mul(CHART_H)
                .checked_div(max)
                .unwrap_or(0);
            // A day with no clicks draws a rule on the baseline rather than
            // nothing. Zero height was indistinguishable from no data at all,
            // and for a window where most days are quiet that is the difference
            // between "nobody clicked" and "the chart is broken".
            let empty = point.clicks == 0;
            let height = if empty { EMPTY_MARK } else { height };
            let y = CHART_H.saturating_sub(height);

            view! {
                <g>
                    <rect
                        class="plot-bar"
                        class:is-empty=empty
                        x=x.to_string()
                        y=y.to_string()
                        width=bar_w.to_string()
                        height=height.to_string()
                        rx="1.5"
                    ></rect>
                    // The full slot, not the bar's width: sized to the bar it
                    // would leave the gap between bars dead, so the readout
                    // would blank out as the pointer crossed it. Consecutive
                    // slots tile exactly, with no overlap and no seam.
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
            // Cleared here rather than per column. A `mouseleave` on each column
            // fires as the pointer crosses into the next one, so the selection
            // would drop to `None` and come back on every boundary — one frame of
            // blank readout per day crossed. Leaving the chart is the only moment
            // there is genuinely no day under the pointer.
            on:mouseleave=move |_| hovered.set(None)
        >
            // Three rules and a baseline. They are what turn a row of bars into
            // something you can read a value off, instead of a shape you can
            // only compare against itself.
            <line class="plot-grid" x1="0" y1="24" x2=CHART_W.to_string() y2="24" />
            <line class="plot-grid" x1="0" y1="48" x2=CHART_W.to_string() y2="48" />
            <line class="plot-grid" x1="0" y1="72" x2=CHART_W.to_string() y2="72" />
            {bars}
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

/// `dd/mm` out of an RFC 3339 day-start, by slice rather than a date parser.
///
/// The string is server-produced and always the same shape, and pulling in a
/// wasm date library to read two fixed offsets out of it would cost more than the
/// whole chart. `.get()` keeps it total: a malformed value renders empty instead
/// of panicking.
pub(super) fn day_label(iso: &str) -> String {
    let day = iso.get(8..10).unwrap_or("");
    let month = iso.get(5..7).unwrap_or("");
    format!("{day}/{month}")
}

/// The day axis under a chart, one label per column. Shared by both screens.
///
/// Outside the SVG on purpose: the charts stretch with `preserveAspectRatio` none,
/// which would squash text drawn inside them. The full `dd/mm` goes in the hover
/// readout; the axis carries the day alone so eight of them fit.
pub(super) fn day_axis(days: &[String], hovered: RwSignal<Option<usize>>) -> impl IntoView {
    let columns = days.len().max(1);

    let labels: Vec<_> = days
        .iter()
        .enumerate()
        .map(|(index, iso)| {
            let day = iso.get(8..10).unwrap_or("").to_owned();
            view! {
                <li class="tick" class:is-active=move || hovered.get() == Some(index)>
                    {day}
                </li>
            }
        })
        .collect();

    // One equal column per day, matching how the plot slices its own width.
    // The axis used to be a flex row with `space-between`, which spreads labels
    // by their own widths and left them drifting away from the bars they name —
    // the further right, the worse. A shared grid is the fix, and it is also the
    // reason the tick is centred rather than aligned to an edge.
    view! {
        <ul class="ticks" style=format!("grid-template-columns:repeat({columns},1fr)")>
            {labels}
        </ul>
    }
}

/// The hovered day and its exact count, for the single-link screen.
///
/// The aggregate screen puts the same information in its legend, where it has one
/// row per line to fill; here there is only one number, so it reads as a sentence
/// instead. Empty when nothing is hovered, and the slot keeps its height so the
/// dialog does not resize under the pointer.
pub(super) fn day_readout(
    series: &[ClickPoint],
    strings: &'static Strings,
    hovered: RwSignal<Option<usize>>,
) -> impl IntoView {
    let series = series.to_owned();

    view! {
        <div class="trace-wrap">
            <span class="trace">
                {move || {
                    hovered
                        .get()
                        .and_then(|index| series.get(index))
                        .map(|point| {
                            format!(
                                "{} · {} {}",
                                day_label(&point.at),
                                point.clicks,
                                strings.stats_day_clicks,
                            )
                        })
                }}
            </span>
        </div>
    }
}

/// The two figures every stats screen opens with.
///
/// Shared because both dialogs ask the same question and answered it with the
/// same markup written twice. Identical is worth naming.
pub(super) fn readout(total: u64, unique: u64, strings: &'static Strings) -> impl IntoView {
    view! {
        <div class="readout">
            <span class="readout-figure">{total.to_string()}</span>
            <span class="readout-unit">{strings.stats_total}</span>
            <span class="readout-aside">{format!("{unique} {}", strings.stats_unique)}</span>
        </div>
    }
}

/// The one-line placeholder both screens show before anything has been read: the
/// error if the first fetch failed, otherwise the loading notice.
pub(super) fn status_line(locale: Locale, failed: bool) -> impl IntoView {
    let strings = locale.strings();
    let message = if failed {
        strings.stats_error
    } else {
        strings.stats_loading
    };

    view! { <p class="status">{message}</p> }
}
