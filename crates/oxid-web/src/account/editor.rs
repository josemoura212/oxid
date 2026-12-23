//! Changing or removing a named link.

use leptos::{html, prelude::*, task::spawn_local};
use oxid_shared::OwnedLink;

use super::{
    Account,
    domains::{Announcement, Announcer, ConfirmRemove, ErrorLine},
    shelf::Shelf,
};
use crate::{
    api::{self, Failure},
    i18n::Locale,
    url::strip_scheme,
};

#[component]
pub(super) fn LinkEditor(
    link: OwnedLink,
    account: Account,
    locale: Signal<Locale>,
) -> impl IntoView {
    let announcer = Announcer::new();
    // The screen is rebuilt around the new destination, so the news of the change
    // has to come from outside it.
    let changed = account
        .retargeted
        .with_untracked(|code| code.as_deref() == Some(link.code.as_str()));
    if changed {
        account.retargeted.set(None);
        // A frame later: the screen takes the focus for itself first.
        request_animation_frame(move || {
            announcer.say(String::new(), |strings| strings.editor_changed);
        });
    }

    view! {
        <section class="link-editor" aria-labelledby="editor-title">
            <h3 id="editor-title" class="breakdown__title">
                {move || locale.get().strings().editor_title}
            </h3>
            <Announcement announcer=announcer locale=locale />
            <Retarget link=link.clone() account=account locale=locale />
            <RemoveLink link=link account=account locale=locale />
        </section>
    }
}

/// Whether saving `typed` would change anything.
fn changes(typed: &str, current: &str) -> bool {
    let typed = typed.trim();
    !typed.is_empty() && typed != current
}

/// Whether the person is still on the data screen of `code`.
fn showing(account: Account, code: &str) -> bool {
    account
        .shelf
        .with_untracked(|shelf| matches!(shelf, Shelf::Stats(open) if open.code == code))
}

/// Opens the data screen again on the new destination, unless it was left.
fn reopen(account: Account, link: OwnedLink) {
    if showing(account, &link.code) {
        account.retargeted.set(Some(link.code.clone()));
        account.shelf.set(Shelf::Stats(link));
    }
}

/// The state of the form that changes the destination.
#[derive(Debug, Clone, Copy)]
struct Change {
    url: RwSignal<String>,
    pending: RwSignal<bool>,
    failure: RwSignal<Option<Failure>>,
    input: NodeRef<html::Input>,
}

impl Change {
    fn save(self, account: Account, link: OwnedLink) {
        let wanted = self.url.get_untracked().trim().to_owned();
        if self.pending.get_untracked() || !changes(&wanted, &link.long_url) {
            return;
        }

        self.pending.set(true);
        self.failure.set(None);
        spawn_local(async move {
            let Some(answer) = account.ask(api::retarget(&link.code, wanted)).await else {
                return;
            };
            match answer {
                Ok(link) => {
                    account.reload().await;
                    reopen(account, link);
                }
                Err(error) => {
                    self.pending.try_set(false);
                    self.failure.try_set(Some(error));
                    if let Some(Some(input)) = self.input.try_get_untracked() {
                        let _outcome = input.focus();
                    }
                }
            }
        });
    }
}

#[component]
fn Retarget(link: OwnedLink, account: Account, locale: Signal<Locale>) -> impl IntoView {
    let form = Change {
        url: RwSignal::new(link.long_url.clone()),
        pending: RwSignal::new(false),
        failure: RwSignal::new(None),
        input: NodeRef::new(),
    };
    let link = StoredValue::new(link);
    let unchanged =
        move || link.with_value(|link| form.url.with(|url| !changes(url, &link.long_url)));

    view! {
        <form
            class="domain-form"
            on:submit=move |ev| {
                ev.prevent_default();
                form.save(account, link.get_value());
            }
        >
            <label class="field__label" for="retarget-url">
                {move || locale.get().strings().editor_url_label}
            </label>
            <div class="domain-form__row">
                <input
                    id="retarget-url"
                    class="input input--mono"
                    type="url"
                    required
                    autocomplete="off"
                    spellcheck="false"
                    node_ref=form.input
                    prop:value=move || form.url.get()
                    on:input:target=move |ev| {
                        form.url.set(ev.target().value());
                        form.failure.set(None);
                    }
                    aria-invalid=move || {
                        let blamed = form
                            .failure
                            .with(|failure| failure.as_ref().is_some_and(blames_the_url));
                        if blamed { "true" } else { "false" }
                    }
                    aria-describedby=move || {
                        if form.failure.read().is_some() {
                            "retarget-hint retarget-error"
                        } else {
                            "retarget-hint"
                        }
                    }
                />
                <button
                    type="submit"
                    class="btn btn--primary"
                    disabled=move || form.pending.get() || unchanged()
                >
                    {move || {
                        let strings = locale.get().strings();
                        if form.pending.get() { strings.editor_saving } else { strings.editor_save }
                    }}
                </button>
            </div>
            {move || {
                form.failure
                    .get()
                    .map(|error| {
                        view! {
                            <ErrorLine
                                id="retarget-error"
                                message=Signal::derive(move || locale.get().failure(&error))
                            />
                        }
                    })
            }}
            <p id="retarget-hint" class="domain-note">
                {move || locale.get().strings().editor_hint}
            </p>
        </form>
    }
}

fn blames_the_url(failure: &Failure) -> bool {
    matches!(
        failure,
        Failure::Refused { kind, .. }
            if kind.ends_with("/invalid-url") || kind.ends_with("/url-too-long")
    )
}

#[component]
fn RemoveLink(link: OwnedLink, account: Account, locale: Signal<Locale>) -> impl IntoView {
    let asking = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let failure = RwSignal::new(None::<Failure>);
    let subject = strip_scheme(&link.short_url).to_owned();
    let code = StoredValue::new(link.code);

    let remove = Callback::new(move |()| {
        let code = code.get_value();
        busy.set(true);
        failure.set(None);
        spawn_local(async move {
            let Some(answer) = account.ask(api::remove_link(&code)).await else {
                return;
            };
            match answer {
                Ok(()) => {
                    account.reload().await;
                    if showing(account, &code) {
                        account.shelf.set(Shelf::Links);
                    }
                }
                Err(error) => {
                    busy.try_set(false);
                    asking.try_set(false);
                    failure.try_set(Some(error));
                }
            }
        });
    });

    view! {
        <Show when=move || asking.get()>
            <p class="domain-note" role="alert">
                {move || locale.get().strings().editor_remove_warning}
            </p>
        </Show>
        <ConfirmRemove
            locale=locale
            ask=|strings| strings.editor_remove
            yes=|strings| strings.remove_confirm
            subject=subject
            busy=busy
            asking=asking
            confirm=remove
        />
        {move || {
            failure
                .get()
                .map(|error| {
                    view! {
                        <ErrorLine message=Signal::derive(move || locale.get().failure(&error)) />
                    }
                })
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::changes;

    #[test]
    fn the_same_destination_is_not_a_change() {
        assert!(!changes("https://a.com/", "https://a.com/"));
        assert!(!changes("  https://a.com/  ", "https://a.com/"));
        assert!(!changes("   ", "https://a.com/"));
        assert!(changes("https://b.com/", "https://a.com/"));
    }
}
