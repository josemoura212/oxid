//! One link's analytics, and the pieces the overview shares with it.

use leptos::{ev::KeyboardEvent, html, prelude::*, task::spawn_local};
use oxid_shared::{ClickBreakdown, ClickSlice, ClickStats, OwnedLink};

use super::{
    Account,
    chart::{chart, count_text, full_date},
    domains::{Announcement, Announcer},
    editor::LinkEditor,
    shelf::ShelfHead,
};
use crate::{
    api::{self, Failure},
    i18n::Locale,
    icon::{Glyph, Icon},
    url::strip_scheme,
};

/// The windows the range tabs offer. Every one sits inside the 30-day ClickHouse
/// TTL, so none of them ever asks for a stretch the server has already dropped.
const STATS_WINDOWS: [u32; 4] = [7, 14, 21, 28];
const DEFAULT_WINDOW: u32 = 7;

#[component]
pub(super) fn LinkStats(
    link: OwnedLink,
    account: Account,
    locale: Signal<Locale>,
) -> impl IntoView {
    let title = strip_scheme(&link.short_url).to_owned();
    let destination = strip_scheme(&link.long_url).to_owned();
    let changed = link.url_changed_at.as_deref().map(full_date);
    let code = link.code.clone();
    let fetch = move |days: u32| {
        let code = code.clone();
        async move { api::link_stats(&code, days).await }
    };

    view! {
        <ShelfHead
            account=account
            locale=locale
            title=Signal::stored(title)
            subtitle=Signal::stored(destination)
        />
        {changed
            .map(|date| {
                view! {
                    <p class="stats-note">
                        {move || {
                            let strings = locale.get().strings();
                            format!(
                                "{} {date}. {}",
                                strings.stats_retargeted,
                                strings.stats_retargeted_note,
                            )
                        }}
                    </p>
                }
            })}
        {windowed(account, locale, fetch, link_figures)}
        {link
            .alias
            .is_some()
            .then(move || view! { <LinkEditor link=link account=account locale=locale /> })}
    }
}

fn link_figures(payload: &ClickStats, locale: Locale) -> AnyView {
    let strings = locale.strings();
    if payload.total == 0 {
        return view! { <p class="shelf-empty">{strings.stats_empty}</p> }.into_any();
    }

    let days: Vec<String> = payload
        .series
        .iter()
        .map(|point| point.at.clone())
        .collect();
    let clicks = vec![payload.series.iter().map(|point| point.clicks).collect()];

    view! {
        {totals(payload.total, payload.unique, locale)}
        {chart(&days, &clicks, strings.stats_title, locale, None)}
        {breakdowns(&payload.breakdown, payload.total, locale)}
    }
    .into_any()
}

/// The window tabs and whatever `render` draws for the chosen one.
///
/// The last answer stays on screen while the next one is on its way, and after a
/// failure.
pub(super) fn windowed<T, Fut>(
    account: Account,
    locale: Signal<Locale>,
    fetch: impl Fn(u32) -> Fut + 'static,
    render: fn(&T, Locale) -> AnyView,
) -> AnyView
where
    T: Send + Sync + 'static,
    Fut: Future<Output = Result<T, Failure>> + 'static,
{
    let days = RwSignal::new(DEFAULT_WINDOW);
    let data = RwSignal::new(None::<T>);
    let failure = RwSignal::new(None::<Failure>);
    let loading = RwSignal::new(true);
    follow(account, days, fetch, data, failure, loading);

    // The button that asks again goes away when it works, and the focus with it. A
    // tab stays, so changing the window moves nothing.
    let announcer = Announcer::new();
    let asked_again = StoredValue::new(false);
    Effect::new(move |_| {
        if loading.get() || !asked_again.get_value() {
            return;
        }
        asked_again.set_value(false);
        if failure.with_untracked(Option::is_none) {
            announcer.say(String::new(), |strings| strings.loaded);
        }
    });

    view! {
        <Announcement announcer=announcer locale=locale />
        <RangeTabs days=days locale=locale />
        {move || {
            failure
                .get()
                .map(|error| {
                    let current = locale.get();
                    let mut message = current.failure(&error);
                    if data.with(Option::is_some) {
                        message = format!("{message} {}", current.strings().stats_stale);
                    }
                    view! {
                        <Problem
                            message=message
                            locale=locale
                            busy=loading
                            retry=Callback::new(move |()| {
                                asked_again.set_value(true);
                                days.notify();
                            })
                        />
                    }
                })
        }}
        <div
            id="stats-panel"
            class="stats-panel"
            role="tabpanel"
            aria-labelledby=move || format!("stats-tab-{}", days.get())
            aria-busy=move || loading.get().to_string()
        >
            {move || {
                data.with(|data| {
                    data.as_ref()
                        .map_or_else(
                            || {
                                loading
                                    .get()
                                    .then(|| {
                                        view! {
                                            <p class="shelf-empty" role="status">
                                                {locale.get().strings().stats_loading}
                                            </p>
                                        }
                                    })
                                    .into_any()
                            },
                            |payload| render(payload, locale.get()),
                        )
                })
            }}
        </div>
    }
    .into_any()
}

/// Fetches for the chosen window, and again whenever it changes or is notified.
fn follow<T, Fut>(
    account: Account,
    days: RwSignal<u32>,
    fetch: impl Fn(u32) -> Fut + 'static,
    data: RwSignal<Option<T>>,
    failure: RwSignal<Option<Failure>>,
    loading: RwSignal<bool>,
) where
    T: Send + Sync + 'static,
    Fut: Future<Output = Result<T, Failure>> + 'static,
{
    let latest = StoredValue::new(0_u32);

    Effect::new(move |_| {
        let request = fetch(days.get());
        let ticket = latest.try_update_value(|ticket| {
            *ticket = ticket.wrapping_add(1);
            *ticket
        });
        loading.set(true);

        spawn_local(async move {
            let Some(outcome) = account.ask(request).await else {
                return;
            };
            // A window already switched away from can answer after the one that
            // replaced it. A screen that is gone has no ticket at all.
            if latest.try_get_value() != ticket {
                return;
            }
            match outcome {
                Ok(payload) => {
                    data.try_set(Some(payload));
                    failure.try_set(None);
                }
                Err(error) => {
                    leptos::logging::warn!("could not load stats: {error}");
                    failure.try_set(Some(error));
                }
            }
            loading.try_set(false);
        });
    });
}

/// A failed read, and the way to ask again.
#[component]
pub(super) fn Problem(
    message: String,
    locale: Signal<Locale>,
    #[prop(into)] busy: Signal<bool>,
    retry: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="links-problem">
            <p class="form-error" role="alert">
                <Icon glyph=Glyph::Alert />
                <span>{message}</span>
            </p>
            <button
                class="btn btn--secondary"
                type="button"
                disabled=move || busy.get()
                on:click=move |_| retry.run(())
            >
                {move || locale.get().strings().retry}
            </button>
        </div>
    }
}

#[component]
fn RangeTabs(days: RwSignal<u32>, locale: Signal<Locale>) -> impl IntoView {
    let tabs = STATS_WINDOWS.map(|window| (window, NodeRef::<html::Button>::new()));
    let steer = move |event: KeyboardEvent| {
        let current = STATS_WINDOWS
            .iter()
            .position(|window| *window == days.get_untracked())
            .unwrap_or(0);
        let Some((window, node)) =
            tab_target(&event.key(), current, tabs.len()).and_then(|next| tabs.get(next).copied())
        else {
            return;
        };

        event.prevent_default();
        days.set(window);
        if let Some(button) = node.get_untracked() {
            let _outcome = button.focus();
        }
    };

    view! {
        <div
            class="tabs"
            role="tablist"
            aria-label=move || locale.get().strings().stats_window
            on:keydown=steer
        >
            {tabs
                .into_iter()
                .map(|(window, node)| {
                    view! {
                        <button
                            id=format!("stats-tab-{window}")
                            node_ref=node
                            class="tab"
                            type="button"
                            role="tab"
                            aria-controls="stats-panel"
                            aria-selected=move || (days.get() == window).to_string()
                            tabindex=move || if days.get() == window { "0" } else { "-1" }
                            on:click=move |_| days.set(window)
                        >
                            {move || format!("{window} {}", locale.get().strings().stats_days)}
                        </button>
                    }
                })
                .collect::<Vec<_>>()}
        </div>
    }
}

/// The tab a key moves to from `current`, wrapping at both ends.
fn tab_target(key: &str, current: usize, len: usize) -> Option<usize> {
    match key {
        "ArrowRight" => current.saturating_add(1).checked_rem(len),
        "ArrowLeft" => current.checked_sub(1).or_else(|| len.checked_sub(1)),
        "Home" => Some(0),
        "End" => len.checked_sub(1),
        _ => None,
    }
}

/// The two figures every stats screen opens with.
pub(super) fn totals(total: u64, unique: u64, locale: Locale) -> impl IntoView {
    let strings = locale.strings();

    view! {
        <div class="stats-totals">
            <p class="stat-pair">
                <span class="stat-pair__value">{count_text(total, locale)}</span>
                <span class="stat-pair__label">{strings.stats_total}</span>
            </p>
            <p class="stat-pair">
                <span class="stat-pair__value">{count_text(unique, locale)}</span>
                <span class="stat-pair__label">{strings.stats_unique}</span>
            </p>
        </div>
    }
}

/// The ranked lists under a chart, and how many bots they leave out.
pub(super) fn breakdowns(breakdown: &ClickBreakdown, total: u64, locale: Locale) -> AnyView {
    let strings = locale.strings();
    // The lists leave bots out and the total does not.
    let people = total.saturating_sub(breakdown.bots);

    let countries = (!breakdown.countries.is_empty()).then(|| {
        ranked_section(
            "stats-countries",
            "breakdown breakdown--wide",
            strings.top_countries,
            ranking(&breakdown.countries, people, locale, country_label),
        )
    });
    let devices = (!breakdown.devices.is_empty()).then(|| {
        ranked_section(
            "stats-devices",
            "breakdown",
            strings.top_devices,
            ranking(&breakdown.devices, people, locale, device_label),
        )
    });
    let referrers = if breakdown.referrers.is_empty() {
        view! { <p class="shelf-meta">{strings.direct_traffic}</p> }.into_any()
    } else {
        ranking(&breakdown.referrers, people, locale, referrer_label)
    };
    let bots = (breakdown.bots != 0).then(|| {
        let unit = if breakdown.bots == 1 {
            strings.bots_excluded_one
        } else {
            strings.bots_excluded_many
        };
        view! { <p class="bots-note">{format!("{} {unit}", count_text(breakdown.bots, locale))}</p> }
    });

    view! {
        <div class="breakdowns">
            {countries}
            {devices}
            {ranked_section("stats-referrers", "breakdown", strings.top_referrers, referrers)}
        </div>
        {bots}
    }
    .into_any()
}

fn ranked_section(
    id: &'static str,
    class: &'static str,
    title: &'static str,
    body: AnyView,
) -> AnyView {
    view! {
        <section class=class aria-labelledby=id>
            <h3 id=id class="breakdown__title">
                {title}
            </h3>
            {body}
        </section>
    }
    .into_any()
}

fn ranking(
    rows: &[ClickSlice],
    people: u64,
    locale: Locale,
    label: fn(&str, Locale) -> String,
) -> AnyView {
    let items: Vec<_> = rows
        .iter()
        .map(|row| {
            let name = label(&row.value, locale);
            let width = share_percent(row.clicks, people);

            view! {
                <li class="rank-item">
                    <div class="rank-item__head">
                        <span class="rank-item__label" title=name>
                            {name.clone()}
                        </span>
                        <span class="rank-item__val">{count_text(row.clicks, locale)}</span>
                    </div>
                    <span class="rank-item__track" aria-hidden="true">
                        <span class="rank-item__bar" style=format!("width:{width}%")></span>
                    </span>
                </li>
            }
        })
        .collect();

    view! { <ul class="rank-list">{items}</ul> }.into_any()
}

fn share_percent(clicks: u64, people: u64) -> u64 {
    clicks
        .saturating_mul(100)
        .checked_div(people)
        .unwrap_or(0)
        .min(100)
}

fn country_label(code: &str, locale: Locale) -> String {
    if code.is_empty() || code == "XX" {
        return locale.strings().stats_country_unknown.to_owned();
    }

    region_name(code, locale).unwrap_or_else(|| code.to_owned())
}

/// The country's name from the browser's own tables.
fn region_name(code: &str, locale: Locale) -> Option<String> {
    // `of` throws on anything that is not shaped like a region, and the binding
    // does not catch it. Cloudflare sends `T1` for Tor.
    if !is_region_code(code) {
        return None;
    }

    let options = js_sys::Intl::DisplayNamesOptions::new();
    options.set_type(js_sys::Intl::DisplayNamesType::Region);
    let locales = js_sys::Array::of1(&js_sys::JsString::from(locale.tag()));

    js_sys::Intl::DisplayNames::new(&locales, &options)
        .of(code)
        .map(String::from)
}

fn is_region_code(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn device_label(device: &str, locale: Locale) -> String {
    let strings = locale.strings();

    match device {
        "mobile" => strings.stats_device_mobile,
        "desktop" => strings.stats_device_desktop,
        "tablet" => strings.stats_device_tablet,
        "bot" => strings.stats_device_bot,
        "other" => strings.stats_device_other,
        unknown => unknown,
    }
    .to_owned()
}

fn referrer_label(host: &str, locale: Locale) -> String {
    if host.is_empty() {
        return locale.strings().stats_referrer_direct.to_owned();
    }

    host.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{is_region_code, share_percent, tab_target};

    #[test]
    fn arrows_wrap_around_the_tabs() {
        assert_eq!(tab_target("ArrowRight", 3, 4), Some(0));
        assert_eq!(tab_target("ArrowLeft", 0, 4), Some(3));
        assert_eq!(tab_target("ArrowRight", 1, 4), Some(2));
        assert_eq!(tab_target("Home", 2, 4), Some(0));
        assert_eq!(tab_target("End", 0, 4), Some(3));
        assert_eq!(tab_target("Tab", 0, 4), None);
    }

    #[test]
    fn a_bar_is_the_share_of_the_people() {
        assert_eq!(share_percent(1, 4), 25);
        assert_eq!(share_percent(5, 4), 100);
        assert_eq!(share_percent(3, 0), 0);
    }

    #[test]
    fn only_two_letters_reach_the_browser() {
        assert!(is_region_code("BR"));
        assert!(!is_region_code("T1"));
        assert!(!is_region_code("BRA"));
        assert!(!is_region_code(""));
    }
}
