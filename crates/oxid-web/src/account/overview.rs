//! Every link of the account in one chart.

use leptos::prelude::*;
use oxid_shared::{OverviewLink, OverviewStats};

use super::{
    Account,
    chart::{chart, count_text, series_fill},
    shelf::ShelfHead,
    stats::{breakdowns, totals, windowed},
};
use crate::{api, i18n::Locale};

/// As many series as there are colour and texture pairs.
const MAX_SERIES: usize = 5;
/// How many links keep their own series once the last one holds the rest.
const NAMED_BESIDE_REST: usize = 4;

#[derive(Debug, PartialEq, Eq)]
struct Series {
    /// `None` for the links summed together.
    name: Option<String>,
    total: u64,
    clicks: Vec<u64>,
}

#[component]
pub(super) fn Overview(account: Account, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <ShelfHead
            account=account
            locale=locale
            title=Signal::derive(move || locale.get().strings().overview_open.to_owned())
            subtitle=Signal::derive(move || locale.get().strings().overview_title.to_owned())
        />
        {windowed(account, locale, api::overview, overview_figures)}
    }
}

fn overview_figures(payload: &OverviewStats, locale: Locale) -> AnyView {
    let strings = locale.strings();
    if payload.links.is_empty() {
        return view! { <p class="shelf-empty">{strings.stats_empty}</p> }.into_any();
    }

    let series = fold_series(&payload.links, payload.days.len());
    let clicks: Vec<Vec<u64>> = series.iter().map(|one| one.clicks.clone()).collect();
    // The server sends series for its busiest links only, while the totals count
    // more than those.
    let charted = payload
        .links
        .iter()
        .fold(0_u64, |sum, link| sum.saturating_add(link.total));
    let partial = charted < payload.total;

    view! {
        {totals(payload.total, payload.unique, locale)}
        {chart(
            &payload.days,
            &clicks,
            strings.overview_open,
            locale,
            Some(legend(&series, locale)),
        )}
        {partial.then(|| view! { <p class="stats-note">{strings.stats_partial}</p> })}
        {breakdowns(&payload.breakdown, payload.total, locale)}
    }
    .into_any()
}

fn legend(series: &[Series], locale: Locale) -> AnyView {
    let items: Vec<_> = series
        .iter()
        .enumerate()
        .map(|(rank, one)| {
            let name = one
                .name
                .clone()
                .unwrap_or_else(|| locale.strings().stats_other_links.to_owned());

            view! {
                <li class="legend__item">
                    <svg class="legend__swatch" viewBox="0 0 8 8" aria-hidden="true">
                        <rect width="8" height="8" fill=series_fill(rank)></rect>
                    </svg>
                    <span class="legend__name">{name}</span>
                    <span class="legend__count">{count_text(one.total, locale)}</span>
                </li>
            }
        })
        .collect();

    view! { <ul class="legend">{items}</ul> }.into_any()
}

/// One series per link while they fit. Past that, the busiest ones and the rest
/// summed. `links` arrives busiest first.
fn fold_series(links: &[OverviewLink], days: usize) -> Vec<Series> {
    let named = if links.len() > MAX_SERIES {
        NAMED_BESIDE_REST
    } else {
        MAX_SERIES
    };
    let (head, rest) = links.split_at_checked(named).unwrap_or((links, &[]));

    let mut series: Vec<Series> = head
        .iter()
        .map(|link| Series {
            name: Some(link.alias.clone().unwrap_or_else(|| link.code.clone())),
            total: link.total,
            clicks: link.clicks.clone(),
        })
        .collect();

    if !rest.is_empty() {
        let mut others = Series {
            name: None,
            total: 0,
            clicks: vec![0; days],
        };
        for link in rest {
            others.total = others.total.saturating_add(link.total);
            for (sum, clicks) in others.clicks.iter_mut().zip(&link.clicks) {
                *sum = sum.saturating_add(*clicks);
            }
        }
        series.push(others);
    }

    series
}

#[cfg(test)]
mod tests {
    use super::{OverviewLink, Series, fold_series};

    fn link(code: &str, clicks: &[u64]) -> OverviewLink {
        OverviewLink {
            code: code.to_owned(),
            alias: None,
            total: clicks.iter().sum(),
            clicks: clicks.to_vec(),
        }
    }

    #[test]
    fn five_links_keep_one_series_each() {
        let links = ["a", "b", "c", "d", "e"].map(|code| link(code, &[1, 0]));

        let series = fold_series(&links, 2);

        assert_eq!(series.len(), 5);
        assert!(series.iter().all(|one| one.name.is_some()));
    }

    #[test]
    fn past_five_the_four_busiest_stay_and_the_rest_is_summed() {
        let links = [
            link("a", &[9, 9]),
            link("b", &[8, 8]),
            link("c", &[7, 7]),
            link("d", &[6, 6]),
            link("e", &[2, 1]),
            link("f", &[0, 3]),
        ];

        let series = fold_series(&links, 2);

        assert_eq!(series.len(), 5);
        assert_eq!(
            series.last(),
            Some(&Series {
                name: None,
                total: 6,
                clicks: vec![2, 4],
            })
        );
    }

    #[test]
    fn a_link_with_a_name_is_shown_by_it() {
        let mut named = link("a", &[1]);
        named.alias = Some("natal-2026".to_owned());

        let series = fold_series(&[named], 1);

        assert_eq!(
            series.first().and_then(|one| one.name.as_deref()),
            Some("natal-2026")
        );
    }
}
