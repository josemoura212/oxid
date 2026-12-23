//! The two screens a link from an e-mail opens.
//!
//! Both arrive on the site root, as `/#verify=…` and `/#reset=…`, because this
//! front end has no router and nginx deliberately refuses to serve `index.html`
//! for unknown paths. A catch-all fallback there would answer 200 for a shortcode
//! that reached the wrong service, hiding the misrouting behind a blank page.
//!
//! **The fragment rather than the query, and that is not cosmetic.** A fragment
//! never leaves the browser. In the query, every click wrote the token into the
//! nginx access log in plain text, and a reset token survives the click, because
//! opening only checks it. Reading pod logs was enough to take an account over
//! before the person finished typing their new password.

use js_sys::JsString;
use leptos::{html, prelude::*};
use oxid_shared::MIN_PASSWORD_LEN;

use crate::{
    account::{Panel, panel::Message},
    api::{self, Failure},
    i18n::Locale,
    icon::{Glyph, Icon},
};

/// What the URL is asking for, if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    Verify(String),
    Reset(String),
}

/// Reads the fragment the page was opened with.
///
/// Returns `None` for an ordinary visit, which is almost every visit. A malformed
/// or empty token reads as `None` too: an empty string would open the screen and
/// then fail against the server for a reason nobody could act on.
pub fn arrival() -> Option<Arrival> {
    pick(&web_sys::window()?.location().hash().ok()?)
}

/// The parsing half, split out so it can be tested without a browser.
fn pick(fragment: &str) -> Option<Arrival> {
    let pairs = fragment.strip_prefix('#').unwrap_or(fragment);

    // `filter_map` rather than `?` on the split. Written with `?`, a pair with no
    // `=` in it returned `None` from the whole function, so `#ref&verify=abc`
    // silently dropped a valid link.
    pairs
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| {
            let value = value.trim();
            if value.is_empty() {
                return None;
            }

            match key {
                "verify" => Some(Arrival::Verify(value.to_owned())),
                "reset" => Some(Arrival::Reset(value.to_owned())),
                _ => None,
            }
        })
}

/// Drops the token from the address bar without reloading.
///
/// A fragment never reaches a server, so this is not about logs. It is about the
/// copy that survives locally: browser history, session restore, and whatever
/// gets pasted when someone copies the address to ask for help.
fn clear_query() {
    let Some(window) = web_sys::window() else {
        return;
    };

    if let Ok(history) = window.history() {
        let _ = history.replace_state_with_url(&JsString::from(""), "", Some("/"));
    }
}

/// Only a spent link is past retrying: after any other failure it still works.
fn is_spent(failure: &Failure) -> bool {
    matches!(failure, Failure::Refused { kind, .. } if kind.ends_with("/invalid-token"))
}

fn rejects_password(failure: &Failure) -> bool {
    matches!(failure, Failure::Refused { kind, .. } if kind.ends_with("/invalid-input"))
}

#[component]
fn SignInButton(
    locale: Signal<Locale>,
    frame: NodeRef<html::Dialog>,
    sign_in: RwSignal<bool>,
) -> impl IntoView {
    view! {
        <button
            class="btn btn--accent btn--full"
            type="button"
            on:click=move |_| {
                if let Some(dialog) = frame.get_untracked() {
                    dialog.close();
                }
                sign_in.set(true);
            }
        >
            {move || locale.get().strings().sign_in}
        </button>
    }
}

/// The link did its job, and signing in is what comes next.
#[component]
fn Finished(
    #[prop(into)] message: Signal<String>,
    locale: Signal<Locale>,
    frame: NodeRef<html::Dialog>,
    sign_in: RwSignal<bool>,
) -> impl IntoView {
    view! {
        <div class="dialog__form">
            <Message text=message />
            <SignInButton locale=locale frame=frame sign_in=sign_in />
        </div>
    }
}

/// Why the link did not work, and the way on from there.
#[component]
fn Refusal(
    failure: Failure,
    retry: Action<(), ()>,
    locale: Signal<Locale>,
    frame: NodeRef<html::Dialog>,
    sign_in: RwSignal<bool>,
) -> impl IntoView {
    let line = NodeRef::<html::P>::new();
    line.on_load(|line| {
        let _outcome = line.focus();
    });
    let spent = is_spent(&failure);

    view! {
        <div class="dialog__form">
            <p class="form-error" role="alert" tabindex="-1" node_ref=line>
                <Icon glyph=Glyph::Alert />
                <span>{move || locale.get().failure(&failure)}</span>
            </p>
            {if spent {
                view! { <SignInButton locale=locale frame=frame sign_in=sign_in /> }.into_any()
            } else {
                view! {
                    <button
                        class="btn btn--accent btn--full"
                        type="button"
                        on:click=move |_| {
                            retry.dispatch(());
                        }
                    >
                        {move || locale.get().strings().retry}
                    </button>
                }
                    .into_any()
            }}
        </div>
    }
}

/// What the confirmation screen is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verifying {
    Working,
    Done,
    /// The failure itself, not "expired": a dropped connection or a 429 leaves a
    /// valid link, and saying otherwise tells the reader to throw it away.
    Failed(Failure),
}

/// Spends a confirmation link and says what happened.
#[component]
pub fn VerifyScreen(
    token: String,
    locale: Signal<Locale>,
    sign_in: RwSignal<bool>,
) -> impl IntoView {
    let state = RwSignal::new(Verifying::Working);
    let open = RwSignal::new(true);
    let frame = NodeRef::<html::Dialog>::new();

    let spend = Action::new_local(move |(): &()| {
        let token = token.clone();
        state.set(Verifying::Working);

        async move {
            match api::verify_email(token).await {
                Ok(()) => {
                    // Only on success. Clearing after a network failure would take
                    // the token out of the URL without having spent it, so a
                    // refresh could not retry.
                    clear_query();
                    state.set(Verifying::Done);
                }
                Err(failure) => state.set(Verifying::Failed(failure)),
            }
        }
    });
    // On mount rather than behind a button: clicking the link in the message was
    // already the decision.
    spend.dispatch(());

    view! {
        <Show when=move || open.get()>
            <Panel
                title=Signal::derive(move || locale.get().strings().verify_title.to_owned())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| open.set(false))
                frame=frame
            >
                {move || match state.get() {
                    Verifying::Working => {
                        view! {
                            <Message text=Signal::derive(move || {
                                locale.get().strings().verify_working.to_owned()
                            }) />
                        }
                            .into_any()
                    }
                    Verifying::Done => {
                        view! {
                            <Finished
                                message=Signal::derive(move || {
                                    locale.get().strings().verify_done.to_owned()
                                })
                                locale=locale
                                frame=frame
                                sign_in=sign_in
                            />
                        }
                            .into_any()
                    }
                    Verifying::Failed(failure) => {
                        view! {
                            <Refusal
                                failure=failure
                                retry=spend
                                locale=locale
                                frame=frame
                                sign_in=sign_in
                            />
                        }
                            .into_any()
                    }
                }}
            </Panel>
        </Show>
    }
}

/// What the reset screen is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Resetting {
    /// Asking the server whether the link is still good, before showing a form
    /// somebody would type a password into for nothing.
    Checking,
    Form,
    Done,
    Invalid(Failure),
}

fn check_action(token: String, state: RwSignal<Resetting>) -> Action<(), ()> {
    Action::new_local(move |(): &()| {
        let token = token.clone();
        state.set(Resetting::Checking);

        async move {
            state.set(match api::check_reset(token).await {
                Ok(()) => Resetting::Form,
                Err(failure) => Resetting::Invalid(failure),
            });
        }
    })
}

fn save_action(
    token: String,
    state: RwSignal<Resetting>,
    password: RwSignal<String>,
    error: RwSignal<Option<Failure>>,
) -> Action<(), ()> {
    Action::new_local(move |(): &()| {
        let token = token.clone();
        let secret = password.get_untracked();
        error.set(None);

        async move {
            match api::reset_password(token, secret).await {
                Ok(()) => {
                    password.set(String::new());
                    clear_query();
                    state.set(Resetting::Done);
                }
                Err(failure) if is_spent(&failure) => state.set(Resetting::Invalid(failure)),
                Err(failure) => error.set(Some(failure)),
            }
        }
    })
}

#[component]
fn ResetForm(
    locale: Signal<Locale>,
    password: RwSignal<String>,
    error: RwSignal<Option<Failure>>,
    save: Action<(), ()>,
) -> impl IntoView {
    let field = NodeRef::<html::Input>::new();
    field.on_load(|input| {
        let _outcome = input.focus();
    });
    let pending = save.pending();
    let rejected = move || error.with(|error| error.as_ref().is_some_and(rejects_password));

    view! {
        <form
            class="dialog__form"
            method="post"
            action="/v1/reset-password"
            on:submit=move |ev| {
                ev.prevent_default();
                save.dispatch(());
            }
        >
            <p class="dialog__text">{move || locale.get().strings().reset_body}</p>
            <div class="field">
                <label class="field__label" for="reset-password">
                    {move || locale.get().strings().reset_new_password}
                </label>
                <input
                    id="reset-password"
                    class="input"
                    type="password"
                    name="password"
                    // Tells a password manager this is a change, so it offers to
                    // update rather than fill.
                    autocomplete="new-password"
                    minlength=MIN_PASSWORD_LEN.to_string()
                    required
                    aria-invalid=move || rejected().to_string()
                    aria-describedby=move || {
                        if rejected() {
                            "reset-password-hint reset-error"
                        } else {
                            "reset-password-hint"
                        }
                    }
                    node_ref=field
                    prop:value=move || password.get()
                    on:input:target=move |ev| password.set(ev.target().value())
                />
                <span id="reset-password-hint" class="field__hint">
                    {move || locale.get().strings().password_hint}
                </span>
            </div>
            {move || {
                error
                    .get()
                    .map(|failure| {
                        view! {
                            <p id="reset-error" class="form-error" role="alert">
                                <Icon glyph=Glyph::Alert />
                                <span>{move || locale.get().failure(&failure)}</span>
                            </p>
                        }
                    })
            }}
            <button class="btn btn--accent btn--full" type="submit" disabled=move || pending.get()>
                {move || {
                    let strings = locale.get().strings();
                    if pending.get() { strings.working } else { strings.reset_save }
                }}
            </button>
        </form>
    }
}

/// Checks a reset link on open, and spends it on save.
///
/// **Two steps on purpose.** Consuming the token when the page loads would kill
/// the link before anyone typed anything: a refresh, a second tab, or a mail
/// client that pre-fetches links would each be enough.
#[component]
pub fn ResetScreen(
    token: String,
    locale: Signal<Locale>,
    sign_in: RwSignal<bool>,
) -> impl IntoView {
    let state = RwSignal::new(Resetting::Checking);
    let open = RwSignal::new(true);
    let frame = NodeRef::<html::Dialog>::new();
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(Option::<Failure>::None);

    let check = check_action(token.clone(), state);
    check.dispatch(());
    let save = save_action(token, state, password, error);

    let dismiss = Callback::new(move |()| {
        password.set(String::new());
        open.set(false);
    });

    view! {
        <Show when=move || open.get()>
            <Panel
                title=Signal::derive(move || locale.get().strings().reset_title.to_owned())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=dismiss
                frame=frame
            >
                {move || match state.get() {
                    Resetting::Checking => {
                        view! {
                            <Message text=Signal::derive(move || {
                                locale.get().strings().reset_checking.to_owned()
                            }) />
                        }
                            .into_any()
                    }
                    Resetting::Form => {
                        view! {
                            <ResetForm locale=locale password=password error=error save=save />
                        }
                            .into_any()
                    }
                    Resetting::Done => {
                        view! {
                            <Finished
                                message=Signal::derive(move || {
                                    locale.get().strings().reset_done.to_owned()
                                })
                                locale=locale
                                frame=frame
                                sign_in=sign_in
                            />
                        }
                            .into_any()
                    }
                    Resetting::Invalid(failure) => {
                        view! {
                            <Refusal
                                failure=failure
                                retry=check
                                locale=locale
                                frame=frame
                                sign_in=sign_in
                            />
                        }
                            .into_any()
                    }
                }}
            </Panel>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{Arrival, is_spent, pick, rejects_password};
    use crate::api::Failure;

    #[test]
    fn an_ordinary_visit_carries_nothing() {
        assert_eq!(pick(""), None);
        assert_eq!(pick("#"), None);
        assert_eq!(pick("#utm_source=x"), None);
    }

    #[test]
    fn both_kinds_are_recognised() {
        assert_eq!(pick("#verify=abc"), Some(Arrival::Verify("abc".to_owned())));
        assert_eq!(pick("#reset=abc"), Some(Arrival::Reset("abc".to_owned())));
    }

    /// The bug this replaced: written with `?` on the split, a pair without an
    /// `=` returned `None` for the whole fragment, so a bare flag before ours threw
    /// away a valid link.
    #[test]
    fn a_valueless_pair_does_not_swallow_the_rest() {
        assert_eq!(
            pick("#ref&verify=abc"),
            Some(Arrival::Verify("abc".to_owned()))
        );
        assert_eq!(
            pick("#a=1&b&reset=xyz"),
            Some(Arrival::Reset("xyz".to_owned()))
        );
    }

    /// An empty value would open the screen and then fail against the server for
    /// a reason nobody could act on.
    #[test]
    fn an_empty_token_is_not_an_arrival() {
        assert_eq!(pick("#verify="), None);
        assert_eq!(
            pick("#verify=&reset=abc"),
            Some(Arrival::Reset("abc".to_owned()))
        );
    }

    fn refused(kind: &str) -> Failure {
        Failure::Refused {
            kind: kind.to_owned(),
            message: String::new(),
        }
    }

    #[test]
    fn only_a_spent_link_is_past_retrying() {
        assert!(is_spent(&refused("https://oxid.uk/problems/invalid-token")));
        assert!(!is_spent(&refused("https://oxid.uk/problems/internal")));
        assert!(!is_spent(&Failure::Unreachable));
        assert!(!is_spent(&Failure::TooMany));
    }

    #[test]
    fn a_refused_password_marks_the_field() {
        assert!(rejects_password(&refused(
            "https://oxid.uk/problems/invalid-input"
        )));
        assert!(!rejects_password(&Failure::Unreachable));
    }
}
