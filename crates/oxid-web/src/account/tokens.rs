//! API tokens: creating, listing and revoking them.

use leptos::{html, prelude::*, task::spawn_local};
use oxid_shared::{ApiTokenSummary, MAX_TOKEN_NAME_LEN};

use super::{
    Account,
    chart::day_label,
    domains::{Announcement, Announcer, ConfirmRemove, ErrorLine, LoadFailure},
    shelf::ShelfHead,
};
use crate::{
    api::{self, Failure},
    clipboard::CopyButton,
    i18n::{Locale, Strings},
};

#[component]
pub(super) fn Tokens(account: Account, locale: Signal<Locale>) -> impl IntoView {
    let announcer = Announcer::new();
    let tokens = RwSignal::new(Vec::<ApiTokenSummary>::new());
    // `None` while the first answer is on its way.
    let loaded = RwSignal::new(None::<Result<(), Failure>>);
    let load = Action::new_local(move |(): &()| async move {
        let Some(answer) = account.ask(api::list_tokens()).await else {
            return;
        };
        let answer = answer.map(|list| {
            tokens.try_set(list);
        });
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
            title=Signal::derive(move || locale.get().strings().tokens_title.to_owned())
            intro=Signal::derive(move || locale.get().strings().tokens_note.to_owned())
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
                view! {
                    <TokenList account=account tokens=tokens locale=locale announcer=announcer />
                }
                    .into_any()
            }
        }}
    }
}

#[component]
fn TokenList(
    account: Account,
    tokens: RwSignal<Vec<ApiTokenSummary>>,
    locale: Signal<Locale>,
    announcer: Announcer,
) -> impl IntoView {
    view! {
        <CreateToken account=account tokens=tokens locale=locale />
        <Show when=move || tokens.with(Vec::is_empty)>
            <p class="shelf-empty">{move || locale.get().strings().tokens_empty}</p>
        </Show>
        <ul class="domain-list">
            <For each=move || tokens.get() key=|token| token.id let:token>
                <TokenItem
                    token=token
                    account=account
                    tokens=tokens
                    locale=locale
                    announcer=announcer
                />
            </For>
        </ul>
    }
}

/// The state of the form that mints a token.
///
/// The secret lives here and nowhere else, not in the list and not in storage.
/// Leaving the screen drops it, which mirrors the server: it kept a digest and
/// cannot produce the token again either.
#[derive(Debug, Clone, Copy)]
struct Mint {
    name: RwSignal<String>,
    pending: RwSignal<bool>,
    failure: RwSignal<Option<Failure>>,
    secret: RwSignal<Option<String>>,
    input: NodeRef<html::Input>,
    reveal: NodeRef<html::Div>,
}

impl Mint {
    fn submit(self, account: Account, tokens: RwSignal<Vec<ApiTokenSummary>>) {
        let wanted = self.name.get_untracked().trim().to_owned();
        if wanted.is_empty() || self.pending.get_untracked() {
            return;
        }

        self.pending.set(true);
        self.failure.set(None);
        spawn_local(async move {
            let Some(answer) = account.ask(api::create_token(wanted)).await else {
                return;
            };
            self.pending.try_set(false);
            match answer {
                Ok(created) => {
                    tokens.try_update(|list| list.insert(0, created.token));
                    self.name.try_set(String::new());
                    self.secret.try_set(Some(created.secret));
                    request_animation_frame(move || {
                        if let Some(Some(reveal)) = self.reveal.try_get_untracked() {
                            let _outcome = reveal.focus();
                        }
                    });
                }
                Err(failure) => {
                    self.failure.try_set(Some(failure));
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

/// The one invalid input the form can still send is one token too many.
fn create_error(locale: Locale, failure: &Failure) -> String {
    if matches!(failure, Failure::Refused { kind, .. } if kind.ends_with("/invalid-input")) {
        locale.strings().tokens_limit.to_owned()
    } else {
        locale.failure(failure)
    }
}

#[component]
fn CreateToken(
    account: Account,
    tokens: RwSignal<Vec<ApiTokenSummary>>,
    locale: Signal<Locale>,
) -> impl IntoView {
    let mint = Mint {
        name: RwSignal::new(String::new()),
        pending: RwSignal::new(false),
        failure: RwSignal::new(None),
        secret: RwSignal::new(None),
        input: NodeRef::new(),
        reveal: NodeRef::new(),
    };

    view! {
        <form
            class="domain-form"
            on:submit=move |ev| {
                ev.prevent_default();
                mint.submit(account, tokens);
            }
        >
            <label class="field__label" for="token-name">
                {move || locale.get().strings().tokens_name_label}
            </label>
            <div class="domain-form__row">
                <input
                    id="token-name"
                    class="input"
                    type="text"
                    required
                    maxlength=MAX_TOKEN_NAME_LEN.to_string()
                    node_ref=mint.input
                    placeholder=move || locale.get().strings().tokens_name_placeholder
                    prop:value=move || mint.name.get()
                    on:input:target=move |ev| {
                        mint.name.set(ev.target().value());
                        mint.failure.set(None);
                    }
                    aria-describedby=move || {
                        mint.failure.read().is_some().then_some("token-error")
                    }
                />
                <button
                    type="submit"
                    class="btn btn--primary"
                    disabled=move || mint.pending.get() || mint.name.read().trim().is_empty()
                >
                    {move || {
                        let strings = locale.get().strings();
                        if mint.pending.get() {
                            strings.tokens_creating
                        } else {
                            strings.tokens_create
                        }
                    }}
                </button>
            </div>
            {move || {
                mint.failure
                    .get()
                    .map(|failure| {
                        view! {
                            <ErrorLine
                                id="token-error"
                                message=Signal::derive(move || {
                                    create_error(locale.get(), &failure)
                                })
                            />
                        }
                    })
            }}
        </form>
        {move || {
            mint.secret
                .get()
                .map(|secret| view! { <Secret mint=mint secret=secret locale=locale /> })
        }}
    }
}

#[component]
fn Secret(mint: Mint, secret: String, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <div
            class="notice manage-secret"
            role="group"
            aria-labelledby="token-secret-warning"
            tabindex="-1"
            node_ref=mint.reveal
        >
            <code class="manage-secret__value">{secret.clone()}</code>
            <p id="token-secret-warning">
                {move || locale.get().strings().tokens_secret_warning}
            </p>
            <div class="manage-confirm">
                <CopyButton text=secret locale=locale class="btn btn--secondary" icon=true />
                <button
                    type="button"
                    class="btn btn--quiet"
                    on:click=move |_| {
                        mint.focus_input();
                        mint.secret.set(None);
                    }
                >
                    {move || locale.get().strings().close}
                </button>
            </div>
        </div>
    }
}

fn history(token: &ApiTokenSummary, strings: &Strings) -> String {
    let used = token.last_used_at.as_deref().map_or_else(
        || strings.tokens_never_used.to_owned(),
        |at| format!("{} {}", strings.tokens_used_prefix, day_label(at)),
    );

    format!(
        "{} {} · {used}",
        strings.tokens_created_prefix,
        day_label(&token.created_at),
    )
}

#[component]
fn TokenItem(
    token: ApiTokenSummary,
    account: Account,
    tokens: RwSignal<Vec<ApiTokenSummary>>,
    locale: Signal<Locale>,
    announcer: Announcer,
) -> impl IntoView {
    let id = token.id;
    let name = token.name.clone();
    let subject = token.name.clone();
    let announced = token.name.clone();
    let busy = RwSignal::new(false);
    let asking = RwSignal::new(false);
    let failure = RwSignal::new(None::<Failure>);

    let revoke = Callback::new(move |()| {
        let revoked = announced.clone();
        busy.set(true);
        failure.set(None);
        spawn_local(async move {
            let Some(answer) = account.ask(api::revoke_token(id)).await else {
                return;
            };
            match answer {
                Ok(()) => {
                    announcer.say(revoked, |strings| strings.tokens_revoked);
                    tokens.try_update(|list| list.retain(|other| other.id != id));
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
        <li class="domain-item">
            <div class="domain-item__head">
                <span class="domain-item__name">{name}</span>
                <ConfirmRemove
                    locale=locale
                    ask=|strings| strings.tokens_revoke
                    yes=|strings| strings.tokens_revoke_confirm
                    subject=subject
                    busy=busy
                    asking=asking
                    confirm=revoke
                />
            </div>
            <p class="domain-note">{move || history(&token, locale.get().strings())}</p>
            {move || {
                failure
                    .get()
                    .map(|error| {
                        view! {
                            <ErrorLine message=Signal::derive(move || {
                                let locale = locale.get();
                                format!(
                                    "{} {}",
                                    locale.strings().tokens_revoke_failed,
                                    locale.failure(&error),
                                )
                            }) />
                        }
                    })
            }}
        </li>
    }
}

#[cfg(test)]
mod tests {
    use oxid_shared::ApiTokenSummary;

    use super::{create_error, history};
    use crate::{api::Failure, i18n::Locale};

    #[test]
    fn a_token_never_used_says_so() {
        let strings = Locale::En.strings();
        let mut token = ApiTokenSummary {
            id: 1,
            name: "laptop".to_owned(),
            created_at: "2026-03-05T10:00:00+00:00".to_owned(),
            last_used_at: None,
        };

        assert_eq!(history(&token, strings), "created 05/03 · never used");

        token.last_used_at = Some("2026-04-07T10:00:00+00:00".to_owned());
        assert_eq!(history(&token, strings), "created 05/03 · last used 07/04");
    }

    #[test]
    fn the_token_limit_is_explained() {
        let failure = Failure::Refused {
            kind: "https://oxid.uk/problems/invalid-input".to_owned(),
            message: "too many tokens".to_owned(),
        };

        assert_eq!(
            create_error(Locale::En, &failure),
            Locale::En.strings().tokens_limit
        );
    }
}
