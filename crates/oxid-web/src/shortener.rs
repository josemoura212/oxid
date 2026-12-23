//! The form that turns a long URL into a short one, and its answer.

use leptos::{ev::SubmitEvent, prelude::*, task::spawn_local};
use oxid_shared::{ShortenRequest, ShortenResponse, is_valid_alias};

use crate::{
    account::{Account, Address, AddressPicker},
    api::{self, Failure},
    clipboard::CopyButton,
    i18n::Locale,
    icon::{Glyph, Icon},
    storage::{self, SavedLink},
    url::{split_short, strip_scheme},
    vault::change,
};

/// Length of every code the API issues. The meter shows it as the target from
/// the first keystroke, so the page states the promise instead of waiting for a
/// response to reveal it.
const CODE_LEN: usize = 7;

const LONG_NAME: usize = 16;

/// The `bool` is whether somebody was signed in at send time: it decides the owner.
type Shorten = Action<(ShortenRequest, bool), Result<ShortenResponse, Failure>>;

type Answer = Signal<Option<Result<ShortenResponse, Failure>>>;

#[component]
pub fn Shortener(
    account: Account,
    links: RwSignal<Vec<SavedLink>>,
    storage_failed: RwSignal<bool>,
    locale: Signal<Locale>,
) -> impl IntoView {
    let url = RwSignal::new(String::new());
    let address = RwSignal::new(Address::default());
    let keep = move |made: ShortenResponse| {
        change(links, storage_failed, |list| {
            storage::prepend(list, SavedLink::from(made));
        });
    };

    // `new_local`: the gloo-net future is not `Send`, and wasm is single
    // threaded anyway.
    let action: Shorten = Action::new_local(move |input: &(ShortenRequest, bool)| {
        let (request, owned) = input.clone();
        async move {
            let answer = api::shorten(request).await;
            match &answer {
                // A link made while signed in belongs to the account. It must not
                // stay on a device that may be somebody else's.
                Ok(made) if owned => {
                    let made = made.clone();
                    spawn_local(async move {
                        account.reload().await;
                        // The session had ended before this link was made, so it
                        // belongs to nobody and no list has it.
                        if account.expired.get_untracked() {
                            keep(made);
                        }
                    });
                }
                Ok(made) => keep(made.clone()),
                // Turns the page anonymous.
                Err(failure) if owned && failure.is_signed_out() => {
                    spawn_local(account.reload());
                }
                // The chosen domain left the account somewhere else.
                Err(failure) if owned && failure.is_missing() => {
                    spawn_local(account.reload_domains());
                }
                Err(_) => {}
            }
            if answer.is_ok() {
                address.update(|chosen| chosen.alias.clear());
            }
            answer
        }
    });

    view! {
        <Title address=address locale=locale />
        <ShortenForm account=account url=url address=address action=action locale=locale />
        <Meter url=url address=address answer=action.value().into() />
        <Outcome answer=action.value().into() locale=locale />
    }
}

#[component]
fn Title(address: RwSignal<Address>, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <h1 id="page-title" class="bench-title">
            <span class="bench-title__lead">{move || locale.get().strings().thesis_lead}</span>
            <span class="bench-title__out">
                {move || {
                    let strings = locale.get().strings();
                    if address.with(|chosen| chosen.domain.is_some()) {
                        strings.shorten_named_turn
                    } else {
                        strings.thesis_turn
                    }
                }}
            </span>
        </h1>
    }
}

#[component]
fn ShortenForm(
    account: Account,
    url: RwSignal<String>,
    address: RwSignal<Address>,
    action: Shorten,
    locale: Signal<Locale>,
) -> impl IntoView {
    let pending = action.pending();
    let answer: Answer = action.value().into();
    let invalid = Signal::derive(move || {
        answer.with(|answer| matches!(answer, Some(Err(error)) if is_url_error(error)))
    });
    let sent = StoredValue::new(None::<ActionAbortHandle>);

    Effect::new(move |before: Option<()>| {
        account.left.track();
        if before.is_some() {
            // `clear` does not stop a call in flight, and its answer would be shown to
            // whoever is here next.
            if let Some(handle) = sent.try_update_value(Option::take).flatten() {
                handle.abort();
            }
            action.clear();
            url.set(String::new());
            address.set(Address::default());
        }
    });

    let submit = move |event: SubmitEvent| {
        event.prevent_default();
        // Until the session is known there is no telling whose link this is.
        let Some(user) = account.user.get_untracked() else {
            return;
        };
        let long = with_scheme(&url.get_untracked());
        url.set(long.clone());
        let request = address.with_untracked(|chosen| shorten_request(long, chosen));
        action.clear();
        sent.set_value(Some(action.dispatch((request, user.is_some()))));
    };

    view! {
        <form
            class="shortener"
            novalidate
            on:submit=submit
            on:input=move |_| {
                if answer.with_untracked(|answer| matches!(answer, Some(Err(_)))) {
                    action.clear();
                }
            }
        >
            <UrlField url=url invalid=invalid locale=locale />
            <AddressPicker account=account address=address locale=locale />
            <button
                class="btn btn--primary shortener__submit"
                type="submit"
                disabled=move || {
                    pending.get() || account.user.get().is_none() || address.with(lacks_name)
                }
            >
                {move || {
                    let strings = locale.get().strings();
                    if pending.get() { strings.shortening } else { strings.shorten }
                }}
            </button>
        </form>
    }
}

#[component]
fn UrlField(url: RwSignal<String>, invalid: Signal<bool>, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <div class="field">
            <label class="field__label" for="long-url">
                {move || locale.get().strings().url_label}
            </label>
            <input
                id="long-url"
                class="input"
                name="url"
                type="url"
                required
                autocomplete="off"
                spellcheck="false"
                placeholder=move || locale.get().strings().url_placeholder
                aria-invalid=move || if invalid.get() { "true" } else { "false" }
                aria-describedby=move || invalid.get().then_some("shorten-error")
                prop:value=url
                on:input:target=move |ev| url.set(ev.target().value())
                on:change:target=move |ev| {
                    let input = ev.target();
                    let typed = input.value();
                    let fixed = with_scheme(&typed);
                    if fixed != typed {
                        // The element too, not only the signal: Enter submits
                        // before the effect behind `prop:value` has run.
                        input.set_value(&fixed);
                        url.set(fixed);
                    }
                }
            />
        </div>
    }
}

/// The signature element: the length of what was pasted collapsing onto the
/// length of what came back. The track is the long URL, the fill is the code.
///
/// Deliberately free of text, so it needs no locale.
#[component]
fn Meter(url: RwSignal<String>, address: RwSignal<Address>, answer: Answer) -> impl IntoView {
    // Reference length for the "before" bar. There is no natural maximum for a
    // URL, so this is the length at which the track reads as full — around what
    // a link worth shortening actually measures.
    const FULL_AT: f64 = 120.0;

    let issued = move || {
        answer.with(|answer| {
            answer
                .as_ref()
                .and_then(|answer| answer.as_ref().ok())
                .map(|response| {
                    (
                        response.long_url.chars().count(),
                        split_short(&response.short_url).1.chars().count(),
                    )
                })
        })
    };
    let typed = move || url.with(|url| url.chars().count());

    let share = move || {
        issued().and_then(|(long, code)| {
            let long = u32::try_from(long).unwrap_or(u32::MAX);
            let code = u32::try_from(code).unwrap_or(u32::MAX);
            // Floor at 1.5% so a very long URL still leaves something visible.
            (long > 0).then(|| f64::max(f64::from(code) / f64::from(long) * 100.0, 1.5))
        })
    };

    // Empty track at rest, filling as the URL grows, collapsing onto the code's
    // share once the answer arrives. A track that starts full would read as
    // "zero characters is the maximum".
    let width = move || {
        share().unwrap_or_else(|| {
            let typed = u32::try_from(typed()).unwrap_or(u32::MAX);
            f64::min(f64::from(typed) / FULL_AT * 100.0, 100.0)
        })
    };

    let from = move || issued().map_or_else(typed, |(long, _)| long);
    let target = move || {
        address.with(|chosen| {
            if chosen.domain.is_some() {
                chosen.alias.trim().chars().count()
            } else {
                CODE_LEN
            }
        })
    };
    let to = move || issued().map_or_else(target, |(_, code)| code);

    view! {
        <div class="meter" aria-hidden="true">
            <span class="meter__num">{from}</span>
            <span class="meter__track">
                <span class="meter__fill" style:width=move || format!("{:.2}%", width())></span>
            </span>
            <span class="meter__num meter__num--out">{to}</span>
        </div>
    }
}

#[component]
fn Outcome(answer: Answer, locale: Signal<Locale>) -> impl IntoView {
    let short_url = move || {
        answer.with(|answer| {
            answer
                .as_ref()
                .and_then(|answer| answer.as_ref().ok())
                .map(|response| response.short_url.clone())
        })
    };
    let failure = move || {
        answer.with(|answer| {
            answer
                .as_ref()
                .and_then(|answer| answer.as_ref().err())
                .cloned()
        })
    };

    view! {
        // Stays in the page while empty: a live region created together with its
        // content is not announced.
        <div aria-live="polite">
            {move || {
                short_url()
                    .map(|short_url| view! { <ResultCard short_url=short_url locale=locale /> })
            }}
        </div>
        {move || {
            failure()
                .map(|failure| {
                    view! {
                        <p id="shorten-error" class="form-error shortener__error" role="alert">
                            <Icon glyph=Glyph::Alert />
                            <span>{explain(locale.get(), &failure)}</span>
                        </p>
                    }
                })
        }}
    }
}

#[component]
fn ResultCard(short_url: String, locale: Signal<Locale>) -> impl IntoView {
    let (host, name) = split_short(&short_url);
    let class = if name.chars().count() > LONG_NAME {
        "result__link result__link--long"
    } else {
        "result__link"
    };
    let (host, name) = (host.to_owned(), name.to_owned());
    let spoken = strip_scheme(&short_url).to_owned();

    view! {
        <section class="result">
            <div class="result__main">
                <a
                    class=class
                    href=short_url.clone()
                    target="_blank"
                    rel="noreferrer"
                    aria-label=spoken
                >
                    // Not `aria-hidden`: the live region announces text, not labels.
                    <span class="result__host">{host}</span>
                    <span class="result__code">{name}</span>
                </a>
            </div>
            <div class="result__actions">
                <CopyButton
                    text=Signal::stored(short_url)
                    locale=locale
                    class="btn btn--accent"
                    icon=true
                />
            </div>
        </section>
    }
}

/// Adds `https://` to a bare `host/path`. A colon before the path is another scheme
/// (`mailto:`) unless it is a host's port.
fn with_scheme(typed: &str) -> String {
    let url = typed.trim();
    let head = url.split(['/', '?', '#']).next().unwrap_or_default();
    let bare = head.split_once(':').map_or_else(
        || !head.is_empty() && !head.contains('@'),
        |(host, port)| (host.contains('.') || host == "localhost") && port.parse::<u16>().is_ok(),
    );

    if bare {
        format!("https://{url}")
    } else {
        url.to_owned()
    }
}

/// The name only goes along with a domain: the service's own generates the code.
fn shorten_request(url: String, address: &Address) -> ShortenRequest {
    ShortenRequest {
        url,
        alias: address
            .domain
            .as_ref()
            .map(|_| address.alias.trim().to_owned()),
        domain: address.domain.clone(),
    }
}

fn lacks_name(address: &Address) -> bool {
    address.domain.is_some() && !is_valid_alias(address.alias.trim())
}

/// The only thing that can be missing here is the chosen domain.
fn explain(locale: Locale, failure: &Failure) -> String {
    if failure.is_missing() {
        locale.strings().error_domain_gone.to_owned()
    } else {
        locale.failure(failure)
    }
}

fn is_url_error(failure: &Failure) -> bool {
    matches!(
        failure,
        Failure::Refused { kind, .. }
            if matches!(kind.rsplit('/').next(), Some("invalid-url" | "url-too-long"))
    )
}

#[cfg(test)]
mod tests {
    use super::{explain, is_url_error, lacks_name, shorten_request, with_scheme};
    use crate::{account::Address, api::Failure, i18n::Locale};

    fn refused(kind: &str) -> Failure {
        Failure::Refused {
            kind: kind.to_owned(),
            message: String::new(),
        }
    }

    #[test]
    fn a_bare_address_gains_https() {
        assert_eq!(
            with_scheme("loja.com.br/pagina"),
            "https://loja.com.br/pagina"
        );
        assert_eq!(with_scheme("  exemplo.com  "), "https://exemplo.com");
        assert_eq!(with_scheme("localhost:3000/a"), "https://localhost:3000/a");
        assert_eq!(
            with_scheme("a.com/r?u=https://b.com"),
            "https://a.com/r?u=https://b.com"
        );
    }

    #[test]
    fn what_already_has_a_scheme_is_left_alone() {
        for typed in [
            "",
            "https://a.com",
            "ftp://a.com",
            "mailto:ana@a.com",
            "tel:5511999",
            "ana@a.com",
            "//a.com",
        ] {
            assert_eq!(with_scheme(typed), typed);
        }
    }

    #[test]
    fn the_name_only_goes_with_a_domain() {
        let mut address = Address {
            domain: None,
            alias: " natal ".to_owned(),
        };
        let request = shorten_request("https://a.com".to_owned(), &address);
        assert_eq!(request.domain, None);
        assert_eq!(request.alias, None);
        assert!(!lacks_name(&address));

        address.domain = Some("go.a.com".to_owned());
        let request = shorten_request("https://a.com".to_owned(), &address);
        assert_eq!(request.domain.as_deref(), Some("go.a.com"));
        assert_eq!(request.alias.as_deref(), Some("natal"));
        assert!(!lacks_name(&address));

        for alias in ["  ", "Natal", "natal-"] {
            address.alias = alias.to_owned();
            assert!(lacks_name(&address), "{alias:?}");
        }
    }

    #[test]
    fn a_missing_domain_is_named() {
        let strings = Locale::En.strings();

        assert_eq!(
            explain(Locale::En, &refused("/problems/not-found")),
            strings.error_domain_gone
        );
        assert_eq!(
            explain(Locale::En, &refused("/problems/alias-taken")),
            strings.error_alias_taken
        );
    }

    #[test]
    fn only_url_refusals_mark_the_field() {
        assert!(is_url_error(&refused("/problems/invalid-url")));
        assert!(is_url_error(&refused("/problems/url-too-long")));
        assert!(!is_url_error(&refused("/problems/alias-taken")));
        assert!(!is_url_error(&Failure::Unreachable));
    }
}
