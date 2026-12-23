//! The daily bars, and the formatting both stats screens share.

use leptos::{ev::KeyboardEvent, prelude::*};

use crate::i18n::Locale;

const VIEW_W: u32 = 320;
const VIEW_H: u64 = 96;
const EMPTY_MARK: u64 = 2;
const BAR_SHARE: f64 = 0.6125;
/// Eight, not seven: the server counts both ends of a week.
const WEEK: usize = 8;

/// Patterns past the first: series never differ by colour alone.
pub(super) const fn series_fill(rank: usize) -> &'static str {
    match rank {
        0 => "var(--series-1)",
        1 => "url(#oxid-series-2)",
        2 => "url(#oxid-series-3)",
        3 => "url(#oxid-series-4)",
        _ => "url(#oxid-series-5)",
    }
}

/// Each of `series` is daily counts on the axis of `days`, in rank order.
pub(super) fn chart(
    days: &[String],
    series: &[Vec<u64>],
    label: &str,
    locale: Locale,
    legend: Option<AnyView>,
) -> AnyView {
    let totals = day_totals(series, days.len());
    let max = totals.iter().copied().max().unwrap_or(0);
    let lines: Vec<String> = days
        .iter()
        .zip(&totals)
        .map(|(iso, total)| format!("{}: {}", day_label(iso), clicks_text(*total, locale)))
        .collect();
    let name = match (days.first(), days.last()) {
        (Some(first), Some(last)) => format!(
            "{label}: {} {} {}",
            day_label(first),
            locale.strings().stats_range_to,
            day_label(last),
        ),
        _ => label.to_owned(),
    };

    let hovered = RwSignal::new(None::<usize>);
    let long = days.len() > WEEK;
    let last = days.len().saturating_sub(1);
    let step = move |event: KeyboardEvent| {
        let at = hovered.get_untracked().unwrap_or(last);
        let next = match event.key().as_str() {
            "ArrowLeft" => at.saturating_sub(1),
            "ArrowRight" => at.saturating_add(1).min(last),
            _ => return,
        };
        event.prevent_default();
        hovered.set(Some(next));
    };
    let stacked = series.len() > 1;
    let reading = long.then(|| readout(lines.clone(), hovered));
    let columns: Vec<_> = (0..days.len())
        .map(|index| column(index, days.len(), series, max, hovered))
        .collect();

    view! {
        <div class="chart">
            {reading}
            <svg
                class="chart__svg"
                viewBox=format!("0 0 {VIEW_W} {VIEW_H}")
                preserveAspectRatio="none"
                role="img"
                aria-label=name
                // A long chart writes one day's count at a time, so the keyboard needs a
                // way to pick the day.
                tabindex=long.then_some("0")
                on:keydown=step
                on:blur=move |_| hovered.set(None)
                // On the whole chart: per column it would blank the readout for a
                // frame every time the pointer crossed into the next day.
                on:mouseleave=move |_| hovered.set(None)
            >
                {stacked.then(patterns)}
                <line class="chart__grid" x1="0" y1="24" x2="320" y2="24" />
                <line class="chart__grid" x1="0" y1="48" x2="320" y2="48" />
                <line class="chart__grid" x1="0" y1="72" x2="320" y2="72" />
                {columns}
                <line class="chart__baseline" x1="0" y1="95.5" x2="320" y2="95.5" />
            </svg>
            {axis(days, &totals, &lines, locale)}
            {legend}
        </div>
    }
    .into_any()
}

fn column(
    index: usize,
    count: usize,
    series: &[Vec<u64>],
    max: u64,
    hovered: RwSignal<Option<usize>>,
) -> AnyView {
    let slot = f64::from(VIEW_W) / f64::from(u32::try_from(count).unwrap_or(u32::MAX).max(1));
    let bar = slot * BAR_SHARE;
    let left = slot * f64::from(u32::try_from(index).unwrap_or(u32::MAX));
    let x = format!("{:.2}", left + (slot - bar) / 2.0);
    let width = format!("{bar:.2}");

    let mut top = VIEW_H;
    let segments: Vec<_> = series
        .iter()
        .enumerate()
        .filter_map(|(rank, clicks)| {
            let clicks = clicks.get(index).copied().filter(|clicks| *clicks != 0)?;
            let height = band_height(clicks, max);
            top = top.saturating_sub(height);

            Some(view! {
                <rect
                    x=x.clone()
                    y=top.to_string()
                    width=width.clone()
                    height=height.to_string()
                    fill=series_fill(rank)
                ></rect>
            })
        })
        .collect();

    // A rule, not nothing: a quiet day has to read differently from a broken chart.
    let blank = segments.is_empty().then(|| {
        view! {
            <rect
                class="chart__empty"
                x=x.clone()
                y=VIEW_H.saturating_sub(EMPTY_MARK).to_string()
                width=width.clone()
                height=EMPTY_MARK.to_string()
            ></rect>
        }
    });

    view! {
        <g on:mouseenter=move |_| hovered.set(Some(index))>
            <rect
                class="chart__hit"
                class:is-active=move || hovered.get() == Some(index)
                x=format!("{left:.2}")
                y="0"
                width=format!("{slot:.2}")
                height=VIEW_H.to_string()
            ></rect>
            {segments}
            {blank}
        </g>
    }
    .into_any()
}

fn patterns() -> impl IntoView {
    view! {
        <defs>
            <pattern id="oxid-series-2" width="4" height="4" patternUnits="userSpaceOnUse">
                <rect width="4" height="4" fill="var(--series-2)"></rect>
                <path
                    d="M-1 1l2-2M0 4l4-4M3 5l2-2"
                    stroke="var(--bg-shelf)"
                    stroke-width="0.9"
                ></path>
            </pattern>
            <pattern id="oxid-series-3" width="4" height="4" patternUnits="userSpaceOnUse">
                <rect width="4" height="4" fill="var(--series-3)"></rect>
                <line x1="0" y1="2" x2="4" y2="2" stroke="var(--bg-shelf)" stroke-width="0.9"></line>
            </pattern>
            <pattern id="oxid-series-4" width="4" height="4" patternUnits="userSpaceOnUse">
                <rect width="4" height="4" fill="var(--series-4)"></rect>
                <path
                    d="M-1 3l2 2M0 0l4 4M3-1l2 2"
                    stroke="var(--bg-shelf)"
                    stroke-width="0.9"
                ></path>
            </pattern>
            <pattern id="oxid-series-5" width="4" height="4" patternUnits="userSpaceOnUse">
                <rect width="4" height="4" fill="var(--series-5)"></rect>
                <line x1="2" y1="0" x2="2" y2="4" stroke="var(--bg-shelf)" stroke-width="0.9"></line>
            </pattern>
        </defs>
    }
}

/// Hidden from screen readers, which already get every day from the axis.
fn readout(lines: Vec<String>, hovered: RwSignal<Option<usize>>) -> impl IntoView {
    view! {
        <p class="chart__readout" aria-hidden="true">
            {move || {
                hovered
                    .get()
                    .and_then(|index| lines.get(index))
                    .or_else(|| lines.last())
                    .cloned()
            }}
        </p>
    }
}

/// HTML rather than SVG text, which `preserveAspectRatio="none"` would squash.
fn axis(days: &[String], totals: &[u64], lines: &[String], locale: Locale) -> AnyView {
    let long = days.len() > WEEK;
    let columns = days.len().max(1);
    let class = if long {
        "chart__axis chart__axis--dense"
    } else {
        "chart__axis"
    };

    let items: Vec<_> = days
        .iter()
        .zip(totals)
        .zip(lines)
        .enumerate()
        .map(|(index, ((iso, total), line))| {
            let shown = if long {
                shows_label(index, days.len())
                    .then(|| {
                        let day = iso.get(8..10).unwrap_or("").to_owned();
                        view! {
                            <span class="chart__day-date" aria-hidden="true">
                                {day}
                            </span>
                        }
                    })
                    .into_any()
            } else {
                view! {
                    <span class="chart__day-date" aria-hidden="true">
                        {day_label(iso)}
                    </span>
                    <span class="chart__day-count" aria-hidden="true">
                        {count_text(*total, locale)}
                    </span>
                }
                .into_any()
            };

            view! {
                <li class="chart__day">
                    <span class="sr-only">{line.clone()}</span>
                    {shown}
                </li>
            }
        })
        .collect();

    view! {
        <ul
            class=class
            style=format!("grid-template-columns:repeat({columns},minmax(0,1fr))")
            aria-label=locale.strings().stats_per_day
        >
            {items}
        </ul>
    }
    .into_any()
}

/// At most eight day numbers on a long axis, counted back from today so the last
/// one always shows.
const fn shows_label(index: usize, len: usize) -> bool {
    let step = len.div_ceil(WEEK);

    len.saturating_sub(1)
        .saturating_sub(index)
        .is_multiple_of(step)
}

fn day_totals(series: &[Vec<u64>], days: usize) -> Vec<u64> {
    (0..days)
        .map(|index| {
            series.iter().fold(0_u64, |sum, clicks| {
                sum.saturating_add(clicks.get(index).copied().unwrap_or(0))
            })
        })
        .collect()
}

/// A segment's height in chart units, at least 1 for any click: rounding it away
/// would deny a click the numbers go on to report.
fn band_height(clicks: u64, max: u64) -> u64 {
    if clicks == 0 {
        return 0;
    }

    clicks
        .saturating_mul(VIEW_H)
        .checked_div(max)
        .unwrap_or(0)
        .max(1)
}

pub(super) fn count_text(value: u64, locale: Locale) -> String {
    let separator = match locale {
        Locale::En => ',',
        Locale::PtBr => '.',
    };
    let digits = value.to_string();

    digits
        .char_indices()
        .flat_map(|(index, digit)| {
            let starts_group = index != 0 && digits.len().saturating_sub(index).is_multiple_of(3);
            starts_group.then_some(separator).into_iter().chain([digit])
        })
        .collect()
}

fn clicks_text(clicks: u64, locale: Locale) -> String {
    let strings = locale.strings();
    let unit = if clicks == 1 {
        strings.stats_click_one
    } else {
        strings.stats_click_many
    };

    format!("{} {unit}", count_text(clicks, locale))
}

/// `dd/mm` out of an RFC 3339 timestamp. A malformed one renders empty parts
/// instead of panicking.
pub(super) fn day_label(iso: &str) -> String {
    let day = iso.get(8..10).unwrap_or("");
    let month = iso.get(5..7).unwrap_or("");
    format!("{day}/{month}")
}

pub(super) fn full_date(iso: &str) -> String {
    format!("{}/{}", day_label(iso), iso.get(0..4).unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::{VIEW_H, band_height, count_text, day_totals, full_date, shows_label};
    use crate::i18n::Locale;

    #[test]
    fn thousands_follow_the_language() {
        assert_eq!(count_text(0, Locale::PtBr), "0");
        assert_eq!(count_text(908, Locale::PtBr), "908");
        assert_eq!(count_text(1231, Locale::PtBr), "1.231");
        assert_eq!(count_text(1231, Locale::En), "1,231");
        assert_eq!(count_text(1_000_000, Locale::En), "1,000,000");
    }

    #[test]
    fn a_long_axis_labels_the_last_day_and_at_most_eight() {
        for len in [15, 22, 29] {
            let shown = (0..len).filter(|index| shows_label(*index, len)).count();

            assert_eq!(shown, 8);
            assert!(shows_label(len.saturating_sub(1), len));
        }
    }

    #[test]
    fn days_sum_across_series_and_a_short_one_counts_as_zero() {
        let series = [vec![1, 1, 1], vec![5]];

        assert_eq!(day_totals(&series, 3), vec![6, 1, 1]);
        assert_eq!(day_totals(&[], 2), vec![0, 0]);
    }

    #[test]
    fn a_single_click_stays_visible_under_a_busy_day() {
        assert_eq!(band_height(10, 10), VIEW_H);
        assert_eq!(band_height(1, 10_000), 1);
        assert_eq!(band_height(0, 10), 0);
        assert_eq!(band_height(0, 0), 0);
    }

    #[test]
    fn a_full_date_keeps_the_year() {
        assert_eq!(full_date("2026-12-16T00:00:00+00:00"), "16/12/2026");
    }
}
