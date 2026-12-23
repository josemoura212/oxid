//! The account's own domains: connecting, verifying and removing them. The
//! pieces the other management screens share live here too.

use leptos::{html, prelude::*, task::spawn_local};
use oxid_shared::{DomainRequest, DomainSummary, MAX_DOMAINS};

use super::{Account, address::site_host, shelf::ShelfHead};
use crate::{
    api::{self, Failure},
    clipboard::CopyButton,
    i18n::{Locale, Strings},
    icon::{Glyph, Icon},
    url::strip_scheme,
};

/// A line of the catalogue, picked when shown so that it follows the language.
pub(super) type Phrase = fn(&'static Strings) -> &'static str;

/// Says what just happened, in a line that outlives the control that did it.
#[derive(Debug, Clone, Copy)]
pub struct Announcer {
    said: RwSignal<Option<(String, Phrase)>>,
    line: NodeRef<html::P>,
}

impl Announcer {
    pub(super) fn new() -> Self {
        Self {
            said: RwSignal::new(None),
            line: NodeRef::new(),
        }
    }

    /// Takes the focus too: the button that was pressed is usually gone by now.
    pub(super) fn say(self, subject: String, phrase: Phrase) {
        self.said.try_set(Some((subject, phrase)));
        if let Some(Some(line)) = self.line.try_get_untracked() {
            let _outcome = line.focus();
        }
    }
}

#[component]
pub(super) fn Announcement(announcer: Announcer, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <p
            class=move || {
                if announcer.said.read().is_some() { "notice manage-line" } else { "sr-only" }
            }
            role="status"
            tabindex="-1"
            node_ref=announcer.line
        >
            {move || {
                announcer
                    .said
                    .get()
                    .map(|(subject, phrase)| {
                        let line = format!("{subject} {}", phrase(locale.get().strings()));
                        line.trim_start().to_owned()
                    })
            }}
        </p>
    }
}

#[component]
pub(super) fn ErrorLine(
    #[prop(into)] message: Signal<String>,
    #[prop(optional)] id: Option<&'static str>,
) -> impl IntoView {
    view! {
        <p id=id class="form-error" role="alert">
            <Icon glyph=Glyph::Alert />
            <span>{move || message.get()}</span>
        </p>
    }
}

/// A list that could not be read, and the way to ask again.
#[component]
pub(super) fn LoadFailure(
    failure: Failure,
    locale: Signal<Locale>,
    #[prop(into)] busy: Signal<bool>,
    retry: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="manage-failed">
            <ErrorLine message=Signal::derive(move || locale.get().failure(&failure)) />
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

/// A destructive button that asks again in place.
#[component]
pub(super) fn ConfirmRemove(
    locale: Signal<Locale>,
    ask: Phrase,
    yes: Phrase,
    /// What goes away, so that one row's button is not named like the next.
    subject: String,
    #[prop(into)] busy: Signal<bool>,
    asking: RwSignal<bool>,
    confirm: Callback<()>,
) -> impl IntoView {
    let opener = NodeRef::<html::Button>::new();
    let cancel = NodeRef::<html::Button>::new();
    let subject = StoredValue::new(subject);
    let named = move |phrase: Phrase| {
        subject.with_value(|subject| format!("{} {subject}", phrase(locale.get().strings())))
    };

    // Each swap removes the button that had the focus. One frame later the other
    // one is in the page.
    Effect::new(move |was: Option<bool>| {
        let open = asking.get();
        if was.is_some_and(|was| was != open) {
            let next = if open { cancel } else { opener };
            request_animation_frame(move || {
                if let Some(Some(button)) = next.try_get_untracked() {
                    let _outcome = button.focus();
                }
            });
        }
        open
    });

    view! {
        <div class="manage-confirm">
            <Show
                when=move || asking.get()
                fallback=move || {
                    view! {
                        <button
                            type="button"
                            class="btn btn--quiet btn--danger"
                            node_ref=opener
                            aria-label=move || named(ask)
                            disabled=move || busy.get()
                            on:click=move |_| asking.set(true)
                        >
                            {move || ask(locale.get().strings())}
                        </button>
                    }
                }
            >
                <button
                    type="button"
                    class="btn btn--quiet btn--danger manage-confirm__yes"
                    aria-label=move || named(yes)
                    disabled=move || busy.get()
                    on:click=move |_| confirm.run(())
                >
                    {move || yes(locale.get().strings())}
                </button>
                <button
                    type="button"
                    class="btn btn--secondary"
                    node_ref=cancel
                    disabled=move || busy.get()
                    on:click=move |_| asking.set(false)
                >
                    {move || locale.get().strings().cancel}
                </button>
            </Show>
        </div>
    }
}

/// Why a domain action did not go through.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Trouble {
    Missing,
    Connected,
    Invalid,
    Failed(Failure),
}

impl Trouble {
    fn text(&self, locale: Locale) -> String {
        let strings = locale.strings();
        match self {
            Self::Missing => strings.domains_record_missing.to_owned(),
            Self::Connected => strings.domains_already_connected.to_owned(),
            Self::Invalid => strings.domains_invalid.to_owned(),
            Self::Failed(failure) => locale.failure(failure),
        }
    }
}

/// What was typed or pasted, as the server would store it.
fn normalize_host(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    strip_scheme(&lower).trim_end_matches('/').to_owned()
}

/// Why `host` should not even be sent.
fn refusal(domains: &[DomainSummary], host: &str) -> Option<Trouble> {
    if host.is_empty() {
        Some(Trouble::Invalid)
    } else if domains.iter().any(|domain| domain.host == host) {
        Some(Trouble::Connected)
    } else {
        None
    }
}

fn refused_by_server(failure: Failure) -> Trouble {
    if matches!(&failure, Failure::Refused { kind, .. } if kind.ends_with("/invalid-input")) {
        Trouble::Invalid
    } else {
        Trouble::Failed(failure)
    }
}

#[component]
pub(super) fn Domains(account: Account, locale: Signal<Locale>) -> impl IntoView {
    let announcer = Announcer::new();
    // `None` while the first answer is on its way.
    let loaded = RwSignal::new(None::<Result<(), Failure>>);
    let load = Action::new_local(move |(): &()| async move {
        let Some(answer) = account.ask(api::domains()).await else {
            return;
        };
        let answer = answer.map(|domains| account.domains.set(domains));
        let retried = loaded.try_with_untracked(|state| matches!(state, Some(Err(_))));
        if retried == Some(true) && answer.is_ok() {
            announcer.say(String::new(), |strings| strings.loaded);
        }
        loaded.try_set(Some(answer));
    });
    load.dispatch(());

    view! {
        <ShelfHead
            account=account
            locale=locale
            title=Signal::derive(move || locale.get().strings().domains_title.to_owned())
            intro=Signal::derive(move || locale.get().strings().domains_intro.to_owned())
        />
        <Announcement announcer=announcer locale=locale />
        {move || match loaded.get() {
            None => {
                view! {
                    <p class="shelf-empty">{move || locale.get().strings().stats_loading}</p>
                }
                    .into_any()
            }
            Some(Err(failure)) => {
                view! {
                    <LoadFailure
                        failure=failure
                        locale=locale
                        busy=load.pending()
                        retry=Callback::new(move |()| {
                            load.dispatch(());
                        })
                    />
                }
                    .into_any()
            }
            Some(Ok(())) => {
                view! { <DomainList account=account locale=locale announcer=announcer /> }
                    .into_any()
            }
        }}
    }
}

#[component]
fn DomainList(account: Account, locale: Signal<Locale>, announcer: Announcer) -> impl IntoView {
    let full = move || account.domains.with(|list| list.len() >= MAX_DOMAINS);
    let empty = move || account.domains.with(Vec::is_empty);

    view! {
        <Show
            when=move || !full()
            fallback=move || {
                view! {
                    <p class="notice manage-line">
                        {move || locale.get().strings().domains_limit}
                    </p>
                }
            }
        >
            <ConnectForm account=account locale=locale announcer=announcer />
        </Show>
        <Show when=empty>
            <p class="shelf-empty">{move || locale.get().strings().domains_empty}</p>
        </Show>
        <ul class="domain-list">
            <For
                each=move || account.domains.get()
                key=|domain| domain.host.clone()
                let:domain
            >
                <DomainItem domain=domain account=account locale=locale announcer=announcer />
            </For>
        </ul>
    }
}

/// The state of the form that connects a domain.
#[derive(Debug, Clone, Copy)]
struct Connect {
    typed: RwSignal<String>,
    pending: RwSignal<bool>,
    trouble: RwSignal<Option<Trouble>>,
    input: NodeRef<html::Input>,
    announcer: Announcer,
}

impl Connect {
    fn submit(self, account: Account) {
        if self.pending.get_untracked() {
            return;
        }
        let host = normalize_host(&self.typed.get_untracked());
        let refused = account.domains.with_untracked(|list| refusal(list, &host));
        if refused.is_some() {
            self.trouble.set(refused);
            self.focus_input();
            return;
        }

        self.pending.set(true);
        self.trouble.set(None);
        spawn_local(async move {
            // No list: one set through the API stays as it is.
            let request = DomainRequest {
                host,
                reserved_names: None,
            };
            let Some(answer) = account.ask(api::connect_domain(request)).await else {
                return;
            };
            self.pending.try_set(false);
            match answer {
                Ok(domain) => {
                    self.typed.try_set(String::new());
                    self.announcer
                        .say(domain.host.clone(), |strings| strings.domains_added);
                    // Listed right away: a failed reload must not hide what was
                    // just connected. It may be there already under the form the
                    // server stores an accented name in.
                    account.domains.update(|list| {
                        list.retain(|known| known.host != domain.host);
                        list.push(domain);
                    });
                    account.reload_domains().await;
                }
                Err(failure) => {
                    self.trouble.try_set(Some(refused_by_server(failure)));
                    self.focus_input();
                }
            }
        });
    }

    fn focus_input(self) {
        if let Some(Some(input)) = self.input.try_get_untracked() {
            let _outcome = input.focus();
        }
    }
}

#[component]
fn ConnectForm(account: Account, locale: Signal<Locale>, announcer: Announcer) -> impl IntoView {
    let form = Connect {
        typed: RwSignal::new(String::new()),
        pending: RwSignal::new(false),
        trouble: RwSignal::new(None),
        input: NodeRef::new(),
        announcer,
    };
    let invalid = move || {
        form.trouble
            .with(|trouble| matches!(trouble, Some(Trouble::Invalid | Trouble::Connected)))
    };

    view! {
        <form
            class="domain-form"
            on:submit=move |ev| {
                ev.prevent_default();
                form.submit(account);
            }
        >
            <label class="field__label" for="domain-input">
                {move || locale.get().strings().domains_field_label}
            </label>
            <div class="domain-form__row">
                <input
                    id="domain-input"
                    class="input"
                    name="domain"
                    type="text"
                    required
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck="false"
                    node_ref=form.input
                    placeholder=move || locale.get().strings().domains_placeholder
                    prop:value=move || form.typed.get()
                    on:input:target=move |ev| {
                        form.typed.set(ev.target().value());
                        form.trouble.set(None);
                    }
                    aria-invalid=move || if invalid() { "true" } else { "false" }
                    aria-describedby=move || {
                        form.trouble.read().is_some().then_some("domain-error")
                    }
                />
                <button
                    type="submit"
                    class="btn btn--primary"
                    disabled=move || form.pending.get()
                >
                    {move || {
                        let strings = locale.get().strings();
                        if form.pending.get() { strings.domains_adding } else { strings.domains_add }
                    }}
                </button>
            </div>
            {move || {
                form.trouble
                    .get()
                    .map(|trouble| {
                        view! {
                            <ErrorLine
                                id="domain-error"
                                message=Signal::derive(move || trouble.text(locale.get()))
                            />
                        }
                    })
            }}
        </form>
    }
}

/// The state of one domain's row, so that waiting and errors stay on their row.
#[derive(Debug, Clone, Copy)]
struct Row {
    host: StoredValue<String>,
    verifying: RwSignal<bool>,
    removing: RwSignal<bool>,
    asking: RwSignal<bool>,
    trouble: RwSignal<Option<Trouble>>,
    announcer: Announcer,
}

impl Row {
    fn new(host: String, announcer: Announcer) -> Self {
        Self {
            host: StoredValue::new(host),
            verifying: RwSignal::new(false),
            removing: RwSignal::new(false),
            asking: RwSignal::new(false),
            trouble: RwSignal::new(None),
            announcer,
        }
    }

    fn busy(self) -> bool {
        self.verifying.get() || self.removing.get()
    }

    fn verify(self, account: Account) {
        let host = self.host.get_value();
        self.verifying.set(true);
        self.trouble.set(None);
        spawn_local(async move {
            let Some(answer) = account.ask(api::verify_domain(&host)).await else {
                return;
            };
            self.verifying.try_set(false);
            match answer {
                // A record that is not there yet also answers 200: only the date
                // says it was found.
                Ok(domain) if domain.verified_at.is_some() => {
                    account.domains.update(|list| {
                        if let Some(known) = list.iter_mut().find(|known| known.host == host) {
                            *known = domain;
                        }
                    });
                    self.announcer
                        .say(host, |strings| strings.domains_now_verified);
                }
                Ok(_) => {
                    self.trouble.try_set(Some(Trouble::Missing));
                }
                Err(failure) => {
                    self.trouble.try_set(Some(Trouble::Failed(failure)));
                }
            }
        });
    }

    fn remove(self, account: Account) {
        let host = self.host.get_value();
        self.removing.set(true);
        self.trouble.set(None);
        spawn_local(async move {
            let Some(answer) = account.ask(api::remove_domain(&host)).await else {
                return;
            };
            match answer {
                Ok(()) => {
                    account
                        .domains
                        .update(|list| list.retain(|domain| domain.host != host));
                    self.announcer.say(host, |strings| strings.domains_removed);
                }
                Err(failure) => {
                    self.removing.try_set(false);
                    self.asking.try_set(false);
                    self.trouble.try_set(Some(Trouble::Failed(failure)));
                }
            }
        });
    }
}

#[component]
fn DomainItem(
    domain: DomainSummary,
    account: Account,
    locale: Signal<Locale>,
    announcer: Announcer,
) -> impl IntoView {
    let DomainSummary {
        host,
        txt_name,
        txt_value,
        ..
    } = domain;
    let row = Row::new(host.clone(), announcer);
    let verified = Memo::new(move |_| {
        account.domains.with(|list| {
            row.host.with_value(|host| {
                list.iter()
                    .any(|known| known.host == *host && known.verified_at.is_some())
            })
        })
    });

    view! {
        <li class="domain-item">
            <div class="domain-item__head">
                <div class="domain-item__id">
                    <span class="domain-item__name">{host}</span>
                    <DomainStatus verified=verified locale=locale />
                </div>
                <Show when=move || verified.get()>
                    <RemoveDomain row=row account=account locale=locale />
                </Show>
            </div>
            <Show
                when=move || verified.get()
                fallback=move || {
                    view! {
                        <PendingDomain
                            row=row
                            account=account
                            locale=locale
                            name=txt_name.clone()
                            value=txt_value.clone()
                        />
                    }
                }
            >
                <PointHere locale=locale />
            </Show>
            {move || row.trouble.get().map(|trouble| row_trouble(trouble, locale))}
        </li>
    }
}

fn row_trouble(trouble: Trouble, locale: Signal<Locale>) -> AnyView {
    if trouble == Trouble::Missing {
        view! {
            <p class="notice" role="alert">
                {move || locale.get().strings().domains_record_missing}
            </p>
        }
        .into_any()
    } else {
        view! { <ErrorLine message=Signal::derive(move || trouble.text(locale.get())) /> }
            .into_any()
    }
}

#[component]
fn DomainStatus(verified: Memo<bool>, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <Show
            when=move || verified.get()
            fallback=move || {
                view! {
                    <span class="status status--pending">
                        <Icon glyph=Glyph::Pending />
                        <span>{move || locale.get().strings().domains_status_pending}</span>
                    </span>
                }
            }
        >
            <span class="status status--ok">
                <Icon glyph=Glyph::Verified />
                <span>{move || locale.get().strings().domains_status_verified}</span>
            </span>
        </Show>
    }
}

#[component]
fn RemoveDomain(row: Row, account: Account, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <ConfirmRemove
            locale=locale
            ask=|strings| strings.domains_remove
            yes=|strings| strings.remove_confirm
            subject=row.host.get_value()
            busy=Signal::derive(move || row.busy())
            asking=row.asking
            confirm=Callback::new(move |()| row.remove(account))
        />
    }
}

/// The record that proves ownership, and the two things to do about it.
#[component]
fn PendingDomain(
    row: Row,
    account: Account,
    locale: Signal<Locale>,
    name: String,
    value: String,
) -> impl IntoView {
    view! {
        <dl class="dns-record">
            <div class="dns-row">
                <dt class="dns-row__label">
                    {move || locale.get().strings().domains_record_type}
                </dt>
                <dd class="dns-row__body">
                    <code class="dns-row__value">"TXT"</code>
                </dd>
            </div>
            <DnsRow label=|strings| strings.domains_record_name value=name locale=locale />
            <DnsRow label=|strings| strings.domains_record_value value=value locale=locale />
        </dl>
        <div class="domain-item__footer">
            <Show when=move || !row.asking.get()>
                <button
                    type="button"
                    class="btn btn--accent"
                    disabled=move || row.busy()
                    on:click=move |_| row.verify(account)
                >
                    {move || {
                        let strings = locale.get().strings();
                        if row.verifying.get() {
                            strings.domains_verifying
                        } else {
                            strings.domains_verify
                        }
                    }}
                </button>
            </Show>
            <RemoveDomain row=row account=account locale=locale />
        </div>
        <p class="domain-note">{move || locale.get().strings().domains_dns_delay}</p>
    }
}

#[component]
fn DnsRow(label: Phrase, value: String, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <div class="dns-row">
            <dt class="dns-row__label">{move || label(locale.get().strings())}</dt>
            <dd class="dns-row__body">
                <code class="dns-row__value">{value.clone()}</code>
                <CopyButton text=value locale=locale />
            </dd>
        </div>
    }
}

#[component]
fn PointHere(locale: Signal<Locale>) -> impl IntoView {
    let target = site_host();

    view! {
        <p class="domain-note">{move || locale.get().strings().domains_cname_hint}</p>
        <div class="domain-item__footer">
            <code class="dns-row__value">{target.clone()}</code>
            <CopyButton text=target locale=locale />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use oxid_shared::DomainSummary;

    use super::{Trouble, normalize_host, refusal, refused_by_server};
    use crate::api::Failure;

    #[test]
    fn a_pasted_address_becomes_a_host() {
        assert_eq!(
            normalize_host("  HTTPS://Go.Example.com/ "),
            "go.example.com"
        );
        assert_eq!(normalize_host("http://go.example.com"), "go.example.com");
        assert_eq!(normalize_host("go.example.com"), "go.example.com");
        assert_eq!(normalize_host("   "), "");
    }

    #[test]
    fn a_connected_host_is_not_sent_again() {
        let domains = [DomainSummary {
            host: "go.example.com".to_owned(),
            reserved_names: vec!["about".to_owned()],
            verified_at: None,
            txt_name: String::new(),
            txt_value: String::new(),
        }];

        assert_eq!(
            refusal(&domains, "go.example.com"),
            Some(Trouble::Connected)
        );
        assert_eq!(refusal(&domains, ""), Some(Trouble::Invalid));
        assert_eq!(refusal(&domains, "links.example.com"), None);
    }

    #[test]
    fn only_bad_input_is_reworded() {
        let refused = |kind: &str| Failure::Refused {
            kind: kind.to_owned(),
            message: String::new(),
        };

        assert_eq!(
            refused_by_server(refused("https://oxid.uk/problems/invalid-input")),
            Trouble::Invalid
        );
        assert_eq!(
            refused_by_server(Failure::TooMany),
            Trouble::Failed(Failure::TooMany)
        );
    }
}
