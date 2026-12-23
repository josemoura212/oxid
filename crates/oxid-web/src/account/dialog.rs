//! Signing in, signing up and asking for a new password.

use leptos::{html, prelude::*};

use super::{
    Account, import_saved,
    menu::focus_corner,
    panel::{Message, Panel},
};
use crate::{
    api::{self, Failure},
    i18n::Locale,
    icon::{Glyph, Icon},
    storage::SavedLink,
};

/// Which form the dialog is showing. Two modes rather than two dialogs: the
/// fields are identical and the only difference is where the submit goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    SignIn,
    SignUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The credentials form, in whichever `Mode` is selected.
    Form,
    /// After a signup. Says a message was sent, never that an account was
    /// created: the server answers the same either way.
    Sent,
    /// The address-only form behind "forgot your password".
    Forgot,
    /// After asking for a reset. Conditional wording, for the same reason.
    ForgotSent,
}

/// Why the last attempt did not go through, kept unworded so that the message
/// follows the language.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Problem {
    Mismatch,
    Call(Failure),
}

impl Problem {
    fn text(&self, locale: Locale) -> String {
        match self {
            Self::Mismatch => locale.strings().password_mismatch.to_owned(),
            Self::Call(failure) => locale.failure(failure),
        }
    }

    fn blames_credentials(&self) -> bool {
        matches!(
            self,
            Self::Call(Failure::Refused { kind, .. }) if kind.ends_with("/invalid-credentials")
        )
    }
}

const fn password_description(hint: bool, error: bool) -> Option<&'static str> {
    match (hint, error) {
        (true, true) => Some("account-password-hint account-error"),
        (true, false) => Some("account-password-hint"),
        (false, true) => Some("account-error"),
        (false, false) => None,
    }
}

/// What every stage of the dialog reads and writes.
#[derive(Clone, Copy)]
struct Flow {
    locale: Signal<Locale>,
    stage: RwSignal<Stage>,
    mode: RwSignal<Mode>,
    email: RwSignal<String>,
    password: RwSignal<String>,
    confirm: RwSignal<String>,
    problem: RwSignal<Option<Problem>>,
    resent: RwSignal<bool>,
    turn: StoredValue<u32>,
}

impl Flow {
    fn new(locale: Signal<Locale>) -> Self {
        Self {
            locale,
            stage: RwSignal::new(Stage::Form),
            mode: RwSignal::new(Mode::SignIn),
            email: RwSignal::new(String::new()),
            password: RwSignal::new(String::new()),
            confirm: RwSignal::new(String::new()),
            problem: RwSignal::new(None),
            resent: RwSignal::new(false),
            turn: StoredValue::new(0),
        }
    }

    /// The outcome of one attempt must not follow to another form. The number
    /// tells a late answer, through [`Self::is_at`], that the person moved on.
    fn clear(self) -> u32 {
        self.problem.set(None);
        self.resent.set(false);
        self.turn.update_value(|turn| *turn = turn.wrapping_add(1));
        self.turn.get_value()
    }

    fn is_at(self, turn: u32) -> bool {
        self.turn.get_value() == turn
    }

    /// Shows how the attempt made at `turn` ended, unless the person moved on.
    fn settle<T>(self, turn: u32, answer: Result<T, Failure>, done: impl FnOnce()) {
        if !self.is_at(turn) {
            return;
        }
        match answer {
            Ok(_) => done(),
            Err(failure) => self.problem.set(Some(Problem::Call(failure))),
        }
    }

    fn go(self, stage: Stage) {
        self.clear();
        self.stage.set(stage);
    }

    fn creating(self) -> bool {
        self.mode.get() == Mode::SignUp
    }

    fn rejected(self) -> bool {
        self.problem
            .with(|problem| problem.as_ref().is_some_and(Problem::blames_credentials))
    }

    fn mismatched(self) -> bool {
        self.problem
            .with(|problem| matches!(problem, Some(Problem::Mismatch)))
    }

    fn title(self) -> String {
        let strings = self.locale.get().strings();

        match self.stage.get() {
            Stage::Sent => strings.check_inbox_title,
            Stage::Forgot | Stage::ForgotSent => strings.forgot_title,
            Stage::Form if self.mode.get() == Mode::SignIn => strings.sign_in,
            Stage::Form => strings.sign_up,
        }
        .to_owned()
    }
}

#[derive(Clone, Copy)]
struct Requests {
    submit: Action<(), ()>,
    resend: Action<(), ()>,
    forgot: Action<(), ()>,
}

fn submit_action(
    flow: Flow,
    account: Account,
    saved: RwSignal<Vec<SavedLink>>,
    frame: NodeRef<html::Dialog>,
) -> Action<(), ()> {
    Action::new_local(move |(): &()| {
        let email = flow.email.get_untracked();
        let password = flow.password.get_untracked();
        let creating = flow.mode.get_untracked() == Mode::SignUp;
        // Checked here rather than on the server: the typo is this browser's
        // business, and a second copy of the password would be one more place
        // for it to be logged.
        let mismatch = creating && password != flow.confirm.get_untracked();
        let turn = flow.clear();

        async move {
            if mismatch {
                flow.problem.set(Some(Problem::Mismatch));
            } else if creating {
                // Answers the same for a new address and a taken one, so the
                // next screen must not be more specific than that.
                flow.settle(turn, api::signup(email, password).await, || {
                    flow.password.set(String::new());
                    flow.confirm.set(String::new());
                    flow.stage.set(Stage::Sent);
                });
            } else {
                match api::login(email, password).await {
                    // Whatever is on screen by now, the browser holds the session.
                    Ok(response) => {
                        account.enter(response);
                        if let Some(dialog) = frame.get_untracked() {
                            dialog.close();
                        }
                        focus_corner();
                        import_saved(account, saved).await;
                    }
                    Err(failure) if flow.is_at(turn) => {
                        flow.problem.set(Some(Problem::Call(failure)));
                    }
                    Err(_) => {}
                }
            }
        }
    })
}

/// The server answers a known and an unknown address alike, so reporting a
/// failed request leaks nothing. Swallowing it showed "on its way" after a 429,
/// with nothing sent.
fn resend_action(flow: Flow) -> Action<(), ()> {
    Action::new_local(move |(): &()| {
        let email = flow.email.get_untracked();
        let turn = flow.clear();

        async move {
            flow.settle(turn, api::resend_verification(email).await, || {
                flow.resent.set(true);
            });
        }
    })
}

fn forgot_action(flow: Flow) -> Action<(), ()> {
    Action::new_local(move |(): &()| {
        let email = flow.email.get_untracked();
        let turn = flow.clear();

        async move {
            flow.settle(turn, api::forgot_password(email).await, || {
                flow.stage.set(Stage::ForgotSent);
            });
        }
    })
}

#[component]
fn Feedback(flow: Flow) -> impl IntoView {
    view! {
        {move || {
            flow.problem
                .get()
                .map(|problem| {
                    view! {
                        <p id="account-error" class="form-error" role="alert">
                            <Icon glyph=Glyph::Alert />
                            <span>{move || problem.text(flow.locale.get())}</span>
                        </p>
                    }
                })
        }}
        <Show when=move || flow.resent.get()>
            <p class="notice" role="status">
                {move || flow.locale.get().strings().resend_sent}
            </p>
        </Show>
    }
}

#[component]
fn EmailField(flow: Flow, field: NodeRef<html::Input>) -> impl IntoView {
    view! {
        <div class="field">
            <label class="field__label" for="account-email">
                {move || flow.locale.get().strings().email_label}
            </label>
            <input
                id="account-email"
                // Several password managers will not fill a field with no name.
                name="username"
                class="input"
                type="email"
                required
                // `username`, not `email`: it is what a manager pairs with the
                // password to store one credential instead of two orphans.
                autocomplete="username"
                inputmode="email"
                autocapitalize="none"
                spellcheck="false"
                autofocus
                aria-invalid=move || flow.rejected().to_string()
                aria-describedby=move || flow.rejected().then_some("account-error")
                node_ref=field
                prop:value=move || flow.email.get()
                on:input:target=move |ev| flow.email.set(ev.target().value())
            />
        </div>
    }
}

#[component]
fn PasswordFields(flow: Flow) -> impl IntoView {
    view! {
        <div class="field">
            <label class="field__label" for="account-password">
                {move || flow.locale.get().strings().password_label}
            </label>
            <input
                id="account-password"
                name="password"
                class="input"
                type="password"
                required
                minlength="12"
                autocomplete=move || match flow.mode.get() {
                    Mode::SignIn => "current-password",
                    Mode::SignUp => "new-password",
                }
                aria-invalid=move || flow.rejected().to_string()
                aria-describedby=move || password_description(flow.creating(), flow.rejected())
                prop:value=move || flow.password.get()
                on:input:target=move |ev| flow.password.set(ev.target().value())
            />
            <Show when=move || flow.creating()>
                <span id="account-password-hint" class="field__hint">
                    {move || flow.locale.get().strings().password_hint}
                </span>
            </Show>
        </div>

        <Show when=move || flow.creating()>
            <div class="field">
                <label class="field__label" for="account-password-confirm">
                    {move || flow.locale.get().strings().password_confirm_label}
                </label>
                <input
                    id="account-password-confirm"
                    name="confirm_password"
                    class="input"
                    type="password"
                    required
                    // Same token as the field above, so a manager fills both
                    // instead of saving two secrets for one account.
                    autocomplete="new-password"
                    aria-invalid=move || flow.mismatched().to_string()
                    aria-describedby=move || flow.mismatched().then_some("account-error")
                    prop:value=move || flow.confirm.get()
                    on:input:target=move |ev| flow.confirm.set(ev.target().value())
                />
            </div>
        </Show>
    }
}

#[component]
fn ResendButton(
    flow: Flow,
    resend: Action<(), ()>,
    class: &'static str,
    /// The address input, where one is on screen.
    #[prop(optional)]
    field: NodeRef<html::Input>,
) -> impl IntoView {
    let pending = resend.pending();

    view! {
        <button
            class=class
            type="button"
            disabled=move || pending.get()
            on:click=move |_| {
                // This button skips the form's validation, and the server
                // answers an empty address with the same success.
                if field.get_untracked().is_none_or(|input| input.report_validity()) {
                    resend.dispatch(());
                }
            }
        >
            {move || {
                let strings = flow.locale.get().strings();
                if pending.get() { strings.working } else { strings.resend }
            }}
        </button>
    }
}

#[component]
fn CredentialsLinks(
    flow: Flow,
    resend: Action<(), ()>,
    field: NodeRef<html::Input>,
) -> impl IntoView {
    view! {
        <div class="dialog__links">
            // The resend is offered whatever happened. Showing it only for an
            // unconfirmed address would put back the oracle the API gave up: the
            // button appearing would mean the address has an account.
            <Show when=move || flow.mode.get() == Mode::SignIn>
                <button class="text-link" type="button" on:click=move |_| flow.go(Stage::Forgot)>
                    {move || flow.locale.get().strings().forgot_password}
                </button>
                <p class="dialog__switch">
                    <span>{move || flow.locale.get().strings().resend_hint}</span>
                    <ResendButton flow=flow resend=resend class="text-link" field=field />
                </p>
            </Show>
            <p class="dialog__switch">
                <span>
                    {move || {
                        let strings = flow.locale.get().strings();
                        if flow.creating() { strings.have_account } else { strings.no_account }
                    }}
                </span>
                <button
                    class="text-link"
                    type="button"
                    on:click=move |_| {
                        flow.clear();
                        flow.mode
                            .update(|mode| {
                                *mode = match *mode {
                                    Mode::SignIn => Mode::SignUp,
                                    Mode::SignUp => Mode::SignIn,
                                };
                            });
                    }
                >
                    {move || {
                        let strings = flow.locale.get().strings();
                        if flow.creating() { strings.sign_in } else { strings.sign_up }
                    }}
                </button>
            </p>
        </div>
    }
}

/// The credentials form, in whichever mode is selected.
#[component]
fn CredentialsPanel(flow: Flow, requests: Requests) -> impl IntoView {
    let field = NodeRef::<html::Input>::new();
    field.on_load(|input| {
        let _outcome = input.focus();
    });
    let pending = requests.submit.pending();

    view! {
        <form
            class="dialog__form"
            // Declared although the submit is intercepted: password managers
            // look for a form that posts somewhere before offering to save.
            method="post"
            action=move || match flow.mode.get() {
                Mode::SignIn => "/v1/login",
                Mode::SignUp => "/v1/signup",
            }
            on:submit=move |ev| {
                ev.prevent_default();
                requests.submit.dispatch(());
            }
        >
            <EmailField flow=flow field=field />
            <PasswordFields flow=flow />
            <Feedback flow=flow />
            <button class="btn btn--accent btn--full" type="submit" disabled=move || pending.get()>
                {move || {
                    let strings = flow.locale.get().strings();
                    if pending.get() {
                        strings.working
                    } else if flow.creating() {
                        strings.sign_up
                    } else {
                        strings.sign_in
                    }
                }}
            </button>
        </form>
        <CredentialsLinks flow=flow resend=requests.resend field=field />
    }
}

#[component]
fn BackToSignIn(flow: Flow) -> impl IntoView {
    view! {
        <div class="dialog__links">
            <button
                class="text-link"
                type="button"
                on:click=move |_| {
                    flow.mode.set(Mode::SignIn);
                    flow.go(Stage::Form);
                }
            >
                {move || flow.locale.get().strings().back_to_sign_in}
            </button>
        </div>
    }
}

/// Reached after a signup, with the address it was sent to.
#[component]
fn SentPanel(flow: Flow, resend: Action<(), ()>) -> impl IntoView {
    view! {
        <div class="dialog__form">
            <Message text=Signal::derive(move || {
                flow.locale.get().strings().check_inbox_body.to_owned()
            }) />
            <p class="dialog__address">{move || flow.email.get()}</p>
            <Feedback flow=flow />
            <ResendButton flow=flow resend=resend class="btn btn--secondary btn--full" />
        </div>
        <BackToSignIn flow=flow />
    }
}

#[component]
fn ForgotPanel(flow: Flow, forgot: Action<(), ()>) -> impl IntoView {
    let field = NodeRef::<html::Input>::new();
    field.on_load(|input| {
        let _outcome = input.focus();
    });
    let pending = forgot.pending();

    view! {
        <form
            class="dialog__form"
            method="post"
            action="/v1/forgot-password"
            on:submit=move |ev| {
                ev.prevent_default();
                forgot.dispatch(());
            }
        >
            <p class="dialog__text">{move || flow.locale.get().strings().forgot_body}</p>
            <div class="field">
                <label class="field__label" for="forgot-email">
                    {move || flow.locale.get().strings().email_label}
                </label>
                <input
                    id="forgot-email"
                    class="input"
                    type="email"
                    name="email"
                    autocomplete="email"
                    required
                    node_ref=field
                    prop:value=move || flow.email.get()
                    on:input:target=move |ev| flow.email.set(ev.target().value())
                />
            </div>
            <Feedback flow=flow />
            <button class="btn btn--accent btn--full" type="submit" disabled=move || pending.get()>
                {move || {
                    let strings = flow.locale.get().strings();
                    if pending.get() { strings.working } else { strings.forgot_send }
                }}
            </button>
        </form>
        <BackToSignIn flow=flow />
    }
}

/// The wording stays conditional whatever happened, so reaching this screen says
/// nothing about the address.
#[component]
fn ForgotSentPanel(flow: Flow) -> impl IntoView {
    view! {
        <div class="dialog__form">
            <Message text=Signal::derive(move || {
                flow.locale.get().strings().forgot_sent.to_owned()
            }) />
        </div>
        <BackToSignIn flow=flow />
    }
}

fn stage_view(flow: Flow, requests: Requests) -> AnyView {
    match flow.stage.get() {
        Stage::Form => view! { <CredentialsPanel flow=flow requests=requests /> }.into_any(),
        Stage::Sent => view! { <SentPanel flow=flow resend=requests.resend /> }.into_any(),
        Stage::Forgot => view! { <ForgotPanel flow=flow forgot=requests.forgot /> }.into_any(),
        Stage::ForgotSent => view! { <ForgotSentPanel flow=flow /> }.into_any(),
    }
}

#[component]
pub fn AccountDialog(
    account: Account,
    locale: Signal<Locale>,
    open: RwSignal<bool>,
    saved: RwSignal<Vec<SavedLink>>,
) -> impl IntoView {
    let frame = NodeRef::<html::Dialog>::new();
    let flow = Flow::new(locale);
    let requests = Requests {
        submit: submit_action(flow, account, saved, frame),
        resend: resend_action(flow),
        forgot: forgot_action(flow),
    };

    // Back to the form, or reopening would land on "check your inbox" again. The
    // passwords go here and not right after signing in: a manager still deciding
    // whether to offer to save reads the fields.
    let dismiss = Callback::new(move |()| {
        open.set(false);
        flow.go(Stage::Form);
        flow.password.set(String::new());
        flow.confirm.set(String::new());
    });

    view! {
        <Show when=move || open.get()>
            <Panel
                title=Signal::derive(move || flow.title())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=dismiss
                frame=frame
            >
                {move || stage_view(flow, requests)}
            </Panel>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{Problem, password_description};
    use crate::api::Failure;

    fn refused(kind: &str) -> Problem {
        Problem::Call(Failure::Refused {
            kind: kind.to_owned(),
            message: String::new(),
        })
    }

    #[test]
    fn only_bad_credentials_mark_the_fields() {
        assert!(refused("https://oxid.uk/problems/invalid-credentials").blames_credentials());
        assert!(!refused("https://oxid.uk/problems/invalid-input").blames_credentials());
        assert!(!Problem::Call(Failure::TooMany).blames_credentials());
        assert!(!Problem::Mismatch.blames_credentials());
    }

    #[test]
    fn the_password_is_described_by_what_is_on_screen() {
        assert_eq!(password_description(false, false), None);
        assert_eq!(password_description(false, true), Some("account-error"));
        assert_eq!(
            password_description(true, false),
            Some("account-password-hint")
        );
        assert_eq!(
            password_description(true, true),
            Some("account-password-hint account-error")
        );
    }
}
