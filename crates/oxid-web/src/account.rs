//! Sign in, sign up, and the links that belong to an account.

use leptos::prelude::*;
use oxid_shared::{
    ApiTokenSummary, ClickBreakdown, ClickPoint, ClickSlice, ClickStats, MAX_TOKEN_NAME_LEN,
    OverviewLink, OverviewStats, OwnedLink,
};

use crate::{
    api,
    app::copy_to_clipboard,
    i18n::{Locale, Strings},
    storage::{self, SavedLink},
};

/// Which form the dialog is showing. Two modes rather than two dialogs: the
/// fields are identical and the only difference is where the submit goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    SignIn,
    SignUp,
}

/// What the account dialog is doing right now.
///
/// Signing up used to end with a session, so the dialog only ever had one screen.
/// Now it ends with a message in an inbox, and the screens after that — "check
/// your inbox", "forgot my password", "a link is on its way" — are states of the
/// same dialog rather than dialogs of their own. They share the panel, the veil
/// and the close button, and none of them is worth its own component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The credentials form, in whichever `Mode` is selected.
    Form,
    /// After a signup. Deliberately says a message was sent, never that an
    /// account was created — the server answers the same either way.
    Sent,
    /// The address-only form behind "forgot your password".
    Forgot,
    /// After asking for a reset. Conditional wording, for the same reason.
    ForgotSent,
}

/// Everything the page needs to know about who is signed in.
#[derive(Debug, Clone, Copy)]
pub struct Account {
    /// `None` while the first check is in flight, `Some(None)` once it comes
    /// back anonymous. Three states, not two — rendering "sign in" before the
    /// answer arrives makes the button flicker for someone who is logged in.
    pub user: RwSignal<Option<Option<i64>>>,
    pub links: RwSignal<Vec<OwnedLink>>,
    pub cursor: RwSignal<Option<String>>,
    /// Set right after a signup that imported saved links, so the note appears
    /// once instead of on every visit.
    pub imported: RwSignal<bool>,
}

impl Default for Account {
    fn default() -> Self {
        Self::new()
    }
}

impl Account {
    pub fn new() -> Self {
        Self {
            user: RwSignal::new(None),
            links: RwSignal::new(Vec::new()),
            cursor: RwSignal::new(None),
            imported: RwSignal::new(false),
        }
    }

    pub fn signed_in(self) -> bool {
        matches!(self.user.get(), Some(Some(_)))
    }

    /// Replaces the list from the first page. Called after signing in and after
    /// an import, both of which invalidate whatever was on screen.
    pub async fn reload(self) {
        match api::owned_links(None).await {
            Ok(page) => {
                self.links.set(page.links);
                self.cursor.set(page.next_cursor);
            }
            Err(error) => leptos::logging::warn!("could not load account links: {error}"),
        }
    }

    pub async fn load_more(self) {
        let Some(cursor) = self.cursor.get() else {
            return;
        };

        match api::owned_links(Some(&cursor)).await {
            Ok(page) => {
                self.links.update(|list| list.extend(page.links));
                self.cursor.set(page.next_cursor);
            }
            Err(error) => leptos::logging::warn!("could not load more links: {error}"),
        }
    }
}

/// Sends the browser's saved links to the account, then reloads the list.
///
/// Failure is logged, not surfaced. The account exists and the person is signed
/// in — the import is a convenience, and blocking the screen on it would trade a
/// working session for an error nobody can act on. The local list is untouched
/// either way, so nothing is lost.
async fn import_saved(account: Account, links: RwSignal<Vec<SavedLink>>) {
    let saved = links.get_untracked();

    if !saved.is_empty() {
        let urls: Vec<String> = saved.into_iter().map(|link| link.long_url).collect();

        match api::import(urls).await {
            Ok(result) => {
                if result.imported > 0 {
                    account.imported.set(true);
                }
                if result.rejected > 0 {
                    leptos::logging::warn!("{} saved links were rejected", result.rejected);
                }

                // **Cleared on success, and this is a fix rather than tidiness.**
                // Nothing else ever empties the browser list, so leaving it here
                // meant every sign-in re-sent the whole thing: dozens of round
                // trips to Postgres holding one connection from a pool of eight,
                // and `imported` flipping true again — which is what made the
                // "your saved links moved into the account" note reappear on
                // every visit, the exact opposite of what its own doc promises.
                //
                // Safe because the import already happened: the links are in the
                // account, and the account list is what renders from here on.
                links.set(Vec::new());
                if let Err(error) = storage::save(&[]) {
                    // Only cosmetic if it fails — the next sign-in re-imports,
                    // which is wasteful but not wrong, since the import is
                    // idempotent per owner.
                    leptos::logging::warn!("could not clear the saved links: {error}");
                }
            }
            Err(error) => leptos::logging::warn!("could not import saved links: {error}"),
        }
    }

    // Outside the guard, and that placement is the fix for a real bug. This used
    // to return early on an empty list, which was harmless while sign-in called
    // `reload` itself. Once sign-in started going through here — the only moment
    // a fresh account can still import, now that signup does not sign anyone in
    // — the early return meant signing in from a browser with nothing saved
    // loaded no links at all.
    account.reload().await;
}

/// Three bars, inlined like the GitHub mark — one 16×16 path is cheaper than a
/// request, and a strict CSP is on the roadmap.
#[component]
fn HamburgerIcon() -> impl IntoView {
    view! {
        <svg
            class="icon"
            viewBox="0 0 16 16"
            width="16"
            height="16"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            aria-hidden="true"
            focusable="false"
        >
            <path d="M2 4h12M2 8h12M2 12h12"></path>
        </svg>
    }
}

/// Drops this browser to the anonymous state after any sign-out — the cookie it
/// held is gone (revoked, or on its way out), so nothing is left to keep.
fn to_anonymous(account: Account) {
    account.user.set(Some(None));
    account.links.set(Vec::new());
    account.cursor.set(None);
    account.imported.set(false);
}

#[component]
pub fn AccountButton(
    account: Account,
    locale: Signal<Locale>,
    open: RwSignal<bool>,
) -> impl IntoView {
    // Local to the button, not lifted to `App`: nothing else needs to know the
    // menu is open, and keeping it here means the veil and the toggle share one
    // signal without threading it through the tree.
    let menu_open = RwSignal::new(false);
    // Same reasoning for the tokens dialog — it is opened from this menu and
    // from nowhere else.
    let tokens_open = RwSignal::new(false);

    let sign_out = Action::new_local(move |(): &()| async move {
        match api::logout().await {
            Ok(()) => to_anonymous(account),
            Err(error) => leptos::logging::warn!("sign out failed: {error}"),
        }
        menu_open.set(false);
    });

    // Revokes every session, then falls to anonymous like an ordinary sign-out —
    // this browser's cookie was among the ones just revoked.
    let sign_out_all = Action::new_local(move |(): &()| async move {
        match api::logout_all().await {
            Ok(()) => to_anonymous(account),
            Err(error) => leptos::logging::warn!("sign out everywhere failed: {error}"),
        }
        menu_open.set(false);
    });

    view! {
        <Show
            when=move || account.signed_in()
            fallback=move || {
                view! {
                    <button class="lang" type="button" on:click=move |_| open.set(true)>
                        {move || locale.get().strings().sign_in}
                    </button>
                }
            }
        >
            <div class="account-menu">
                <button
                    class="lang account-menu-toggle"
                    type="button"
                    aria-haspopup="menu"
                    aria-expanded=move || if menu_open.get() { "true" } else { "false" }
                    aria-label=move || locale.get().strings().account_menu
                    title=move || locale.get().strings().account_menu
                    on:click=move |_| menu_open.update(|o| *o = !*o)
                >
                    <HamburgerIcon />
                </button>

                <Show when=move || menu_open.get()>
                    // A full-window veil so a click anywhere outside the menu
                    // closes it — the plain-CSS equivalent of a click-away
                    // listener, without reaching for a global event handler.
                    <div
                        class="menu-veil"
                        role="presentation"
                        on:click=move |_| menu_open.set(false)
                    ></div>
                    <div class="account-dropdown" role="menu">
                        <button
                            class="menu-item"
                            type="button"
                            role="menuitem"
                            on:click=move |_| {
                                menu_open.set(false);
                                tokens_open.set(true);
                            }
                        >
                            {move || locale.get().strings().tokens_menu}
                        </button>
                        <button
                            class="menu-item"
                            type="button"
                            role="menuitem"
                            on:click=move |_| {
                                sign_out.dispatch(());
                            }
                        >
                            {move || locale.get().strings().sign_out}
                        </button>
                        <button
                            class="menu-item"
                            type="button"
                            role="menuitem"
                            on:click=move |_| {
                                sign_out_all.dispatch(());
                            }
                        >
                            {move || locale.get().strings().sign_out_all}
                        </button>
                    </div>
                </Show>
            </div>

            <TokensDialog open=tokens_open locale=locale />
        </Show>
    }
}

/// The two fields, extracted so the dialog stays readable.
///
/// Identical between signing in and signing up — only `autocomplete` differs,
/// and that difference is what tells a password manager whether to offer to save
/// or to fill.
#[component]
fn CredentialsFields(
    locale: Signal<Locale>,
    mode: RwSignal<Mode>,
    email: ReadSignal<String>,
    set_email: WriteSignal<String>,
    password: ReadSignal<String>,
    set_password: WriteSignal<String>,
    confirm: ReadSignal<String>,
    set_confirm: WriteSignal<String>,
) -> impl IntoView {
    view! {
        <label class="field" for="account-email">
            <span class="field-label">{move || locale.get().strings().email_label}</span>
            <input
                id="account-email"
                // `name` as well as `autocomplete`: password managers fall back to
                // matching on it, and several will not offer to fill a field that
                // has none.
                name="username"
                class="field-input"
                type="email"
                required
                // `username`, not `email`. The spec reserves `email` for an
                // address that is merely an address; the field that identifies
                // the account is `username`, and it is what a manager pairs with
                // the password to store one credential instead of two orphans.
                autocomplete="username"
                // Gets the @ keyboard on a phone without changing validation.
                inputmode="email"
                autocapitalize="none"
                spellcheck="false"
                autofocus
                prop:value=email
                on:input:target=move |ev| set_email.set(ev.target().value())
            />
        </label>

        <label class="field" for="account-password">
            <span class="field-label">{move || locale.get().strings().password_label}</span>
            <input
                id="account-password"
                name="password"
                class="field-input"
                type="password"
                required
                minlength="12"
                // The one difference between the two modes, and it is what tells
                // the manager whether to offer to fill an existing secret or to
                // generate and save a new one.
                autocomplete=move || match mode.get() {
                    Mode::SignIn => "current-password",
                    Mode::SignUp => "new-password",
                }
                prop:value=password
                on:input:target=move |ev| set_password.set(ev.target().value())
            />
            <Show when=move || mode.get() == Mode::SignUp>
                <span class="field-hint">
                    {move || locale.get().strings().password_hint}
                </span>
            </Show>
        </label>

        // Signup only. On the login form a second field would be asking someone
        // to type a password they are trying to recall — twice.
        <Show when=move || mode.get() == Mode::SignUp>
            <label class="field" for="account-password-confirm">
                <span class="field-label">
                    {move || locale.get().strings().password_confirm_label}
                </span>
                <input
                    id="account-password-confirm"
                    name="confirm_password"
                    class="field-input"
                    type="password"
                    required
                    // Same token as the field above, so a manager recognises the
                    // pair and fills both rather than offering to save two
                    // different secrets for one account.
                    autocomplete="new-password"
                    prop:value=confirm
                    on:input:target=move |ev| set_confirm.set(ev.target().value())
                />
            </label>
        </Show>
    }
}

/// Submit plus the link that switches between the two modes.
///
/// Switching clears the error: a message about the wrong password makes no sense
/// once the form has become a signup, and leaving it there reads as a failure
/// that just happened.
#[component]
fn DialogActions(
    locale: Signal<Locale>,
    mode: RwSignal<Mode>,
    error: RwSignal<Option<String>>,
    pending: Signal<bool>,
) -> impl IntoView {
    view! {
        <div class="panel-foot">
            <button class="btn" type="submit" disabled=move || pending.get()>
                {move || {
                    let strings = locale.get().strings();
                    if pending.get() {
                        strings.working
                    } else if mode.get() == Mode::SignIn {
                        strings.sign_in
                    } else {
                        strings.sign_up
                    }
                }}
            </button>

            <button
                class="btn--link"
                type="button"
                on:click=move |_| {
                    error.set(None);
                    mode
                        .set(if mode.get() == Mode::SignIn { Mode::SignUp } else { Mode::SignIn });
                }
            >
                {move || {
                    let strings = locale.get().strings();
                    if mode.get() == Mode::SignIn { strings.no_account } else { strings.have_account }
                }}
            </button>
        </div>
    }
}

/// "We sent a message to this address."
///
/// Reached two ways: right after a signup, and after a sign-in refused because
/// the address was never confirmed. The second route is the one that matters —
/// without it, anyone who lost the first message had a 403 and nowhere to go.
#[component]
fn SentPanel(
    locale: Signal<Locale>,
    email: ReadSignal<String>,
    note: RwSignal<Option<&'static str>>,
    error: RwSignal<Option<String>>,
    resend: Callback<()>,
    back: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="panel-body">
            <p class="note">{move || locale.get().strings().check_inbox_body}</p>
            <p class="secret-value">{move || email.get()}</p>

            <Show when=move || note.get().is_some()>
                <p class="status" role="status">
                    {move || locale.get().strings().resend_sent}
                </p>
            </Show>
            <Show when=move || error.get().is_some()>
                <p class="status status--error" role="alert">
                    {move || error.get()}
                </p>
            </Show>
        </div>
        <div class="panel-foot">
            <button class="btn--link" type="button" on:click=move |_| resend.run(())>
                {move || locale.get().strings().resend}
            </button>
            <button class="btn--link" type="button" on:click=move |_| back.run(())>
                {move || locale.get().strings().back_to_sign_in}
            </button>
        </div>
    }
}

/// The address-only form behind "forgot your password".
#[component]
fn ForgotPanel(
    locale: Signal<Locale>,
    email: ReadSignal<String>,
    set_email: WriteSignal<String>,
    error: RwSignal<Option<String>>,
    submit: Callback<()>,
    back: Callback<()>,
) -> impl IntoView {
    view! {
        <form
            method="post"
            action="/v1/forgot-password"
            on:submit=move |ev| {
                ev.prevent_default();
                submit.run(());
            }
        >
            <div class="panel-body">
                <div class="stack">
                    <p class="note">{move || locale.get().strings().forgot_body}</p>

                    <Show when=move || error.get().is_some()>
                        <p class="status status--error" role="alert">
                            {move || error.get()}
                        </p>
                    </Show>

                    <label class="field" for="forgot-email">
                        <span class="field-label">
                            {move || locale.get().strings().email_label}
                        </span>
                        <input
                            id="forgot-email"
                            class="field-input"
                            type="email"
                            name="email"
                            autocomplete="email"
                            required
                            prop:value=move || email.get()
                            on:input=move |ev| set_email.set(event_target_value(&ev))
                        />
                    </label>
                </div>
            </div>
            <div class="panel-foot">
                <button class="btn" type="submit">
                    {move || locale.get().strings().forgot_send}
                </button>
                <button class="btn--link" type="button" on:click=move |_| back.run(())>
                    {move || locale.get().strings().back_to_sign_in}
                </button>
            </div>
        </form>
    }
}

/// The credentials form, in whichever mode is selected.
#[component]
fn CredentialsPanel(
    locale: Signal<Locale>,
    mode: RwSignal<Mode>,
    email: ReadSignal<String>,
    set_email: WriteSignal<String>,
    password: ReadSignal<String>,
    set_password: WriteSignal<String>,
    confirm: ReadSignal<String>,
    set_confirm: WriteSignal<String>,
    error: RwSignal<Option<String>>,
    note: RwSignal<Option<&'static str>>,
    pending: Signal<bool>,
    submit: Callback<()>,
    forgot: Callback<()>,
    resend: Callback<()>,
) -> impl IntoView {
    view! {
        <form
            // Declared even though the submit is intercepted. Password managers
            // look for a form that posts somewhere before they offer to save a
            // credential — a form with neither method nor action reads as a
            // widget, not a login. The path is the real endpoint, so if scripting
            // ever fails the browser posts to something that exists.
            method="post"
            action=move || match mode.get() {
                Mode::SignIn => "/v1/login",
                Mode::SignUp => "/v1/signup",
            }
            on:submit=move |ev| {
                ev.prevent_default();
                submit.run(());
            }
        >
            <div class="panel-body">
                <div class="stack">
                    <CredentialsFields
                        locale=locale
                        mode=mode
                        email=email
                        set_email=set_email
                        password=password
                        set_password=set_password
                        confirm=confirm
                        set_confirm=set_confirm
                    />

                    <Show when=move || error.get().is_some()>
                        <p class="status status--error" role="alert">
                            {move || error.get()}
                        </p>
                    </Show>
                    <Show when=move || note.get().is_some()>
                        <p class="status" role="status">
                            {move || locale.get().strings().resend_sent}
                        </p>
                    </Show>

                    // Only on sign-in: offering these while someone is creating an
                    // account answers questions they have not asked.
                    //
                    // The resend is offered **unconditionally**, not in reaction to
                    // a failed sign-in. Showing it only for an unconfirmed address
                    // would put the oracle back in the interface after the API gave
                    // it up: the button appearing would mean "this address has an
                    // account, and it is unconfirmed".
                    <Show when=move || mode.get() == Mode::SignIn>
                        <button class="btn--link" type="button" on:click=move |_| forgot.run(())>
                            {move || locale.get().strings().forgot_password}
                        </button>
                        <button class="btn--link" type="button" on:click=move |_| resend.run(())>
                            {move || locale.get().strings().resend_hint}
                        </button>
                    </Show>
                </div>
            </div>

            <DialogActions locale=locale mode=mode error=error pending=pending />
        </form>
    }
}

/// Everything the four stages need, so the branch can move out of the component.
#[derive(Clone, Copy)]
struct Screen {
    locale: Signal<Locale>,
    stage: RwSignal<Stage>,
    mode: RwSignal<Mode>,
    note: RwSignal<Option<&'static str>>,
    error: RwSignal<Option<String>>,
    email: ReadSignal<String>,
    set_email: WriteSignal<String>,
    password: ReadSignal<String>,
    set_password: WriteSignal<String>,
    confirm: ReadSignal<String>,
    set_confirm: WriteSignal<String>,
    pending: Signal<bool>,
    submit: Callback<()>,
    resend: Callback<()>,
    forgot: Callback<()>,
    to_sign_in: Callback<()>,
}

/// Which of the four panels is on screen.
fn stage_view(screen: &Screen) -> AnyView {
    let Screen {
        locale,
        stage,
        mode,
        note,
        error,
        email,
        set_email,
        password,
        set_password,
        confirm,
        set_confirm,
        pending,
        submit,
        resend,
        forgot,
        to_sign_in,
    } = *screen;

    match stage.get() {
        Stage::Sent => view! {
            <SentPanel
                locale=locale
                email=email
                note=note
                error=error
                resend=resend
                back=to_sign_in
            />
        }
        .into_any(),
        Stage::ForgotSent => view! { <ForgotSentPanel locale=locale back=to_sign_in /> }.into_any(),
        Stage::Forgot => view! {
            <ForgotPanel
                locale=locale
                email=email
                set_email=set_email
                error=error
                submit=forgot
                back=to_sign_in
            />
        }
        .into_any(),
        Stage::Form => view! {
            <CredentialsPanel
                locale=locale
                mode=mode
                email=email
                set_email=set_email
                password=password
                set_password=set_password
                confirm=confirm
                set_confirm=set_confirm
                error=error
                note=note
                pending=pending
                submit=submit
                forgot=Callback::new(move |()| {
                    error.set(None);
                    stage.set(Stage::Forgot);
                })
                resend=resend
            />
        }
        .into_any(),
    }
}

/// The dialog's heading, which is the one thing that varies across all four
/// stages. Out of line so the component body reads as four branches rather than
/// four branches plus a fifth match.
fn dialog_title(locale: Signal<Locale>, stage: RwSignal<Stage>, mode: RwSignal<Mode>) -> String {
    let strings = locale.get().strings();

    match stage.get() {
        Stage::Sent => strings.check_inbox_title.to_owned(),
        Stage::Forgot | Stage::ForgotSent => strings.forgot_title.to_owned(),
        Stage::Form if mode.get() == Mode::SignIn => strings.sign_in.to_owned(),
        Stage::Form => strings.sign_up.to_owned(),
    }
}

/// "If that address has an account, a link is on its way."
///
/// The wording stays conditional whatever happens, so reaching this screen says
/// nothing about the address — which is the only reason it can be shown at all.
#[component]
fn ForgotSentPanel(locale: Signal<Locale>, back: Callback<()>) -> impl IntoView {
    view! {
        <div class="panel-body">
            <p class="note">{move || locale.get().strings().forgot_sent}</p>
        </div>
        <div class="panel-foot">
            <button class="btn--link" type="button" on:click=move |_| back.run(())>
                {move || locale.get().strings().back_to_sign_in}
            </button>
        </div>
    }
}

/// The three requests the dialog can make, built together.
///
/// Extracted from the component because the body had grown past what anyone
/// reads in one pass — and because these three share every signal they touch, so
/// they belong next to each other rather than interleaved with markup.
struct Requests {
    submit: Action<(), ()>,
    resend: Action<(), ()>,
    forgot: Action<(), ()>,
}

#[component]
pub fn AccountDialog(
    account: Account,
    locale: Signal<Locale>,
    open: RwSignal<bool>,
    saved: RwSignal<Vec<SavedLink>>,
) -> impl IntoView {
    let mode = RwSignal::new(Mode::SignIn);
    let stage = RwSignal::new(Stage::Form);
    let (email, set_email) = signal(String::new());
    let (password, set_password) = signal(String::new());
    let (confirm, set_confirm) = signal(String::new());
    let error = RwSignal::new(Option::<String>::None);
    let note = RwSignal::new(Option::<&'static str>::None);

    let Requests {
        submit,
        resend,
        forgot,
    } = requests(
        account,
        locale,
        open,
        saved,
        stage,
        mode,
        note,
        error,
        email,
        password,
        confirm,
        set_password,
        set_confirm,
    );

    let pending = submit.pending();

    // Leaving resets the dialog. Without this, closing on "check your inbox" and
    // reopening lands back on that screen with no way to reach the form.
    let dismiss = move || {
        open.set(false);
        stage.set(Stage::Form);
        error.set(None);
        note.set(None);
    };

    let to_sign_in = Callback::new(move |()| {
        error.set(None);
        note.set(None);
        mode.set(Mode::SignIn);
        stage.set(Stage::Form);
    });

    let screen = Screen {
        locale,
        stage,
        mode,
        note,
        error,
        email,
        set_email,
        password,
        set_password,
        confirm,
        set_confirm,
        pending: Signal::derive(move || pending.get()),
        submit: Callback::new(move |()| {
            submit.dispatch(());
        }),
        resend: Callback::new(move |()| {
            resend.dispatch(());
        }),
        forgot: Callback::new(move |()| {
            forgot.dispatch(());
        }),
        to_sign_in,
    };

    view! {
        <Show when=move || open.get()>
            <Panel
                eyebrow=Signal::derive(move || locale.get().strings().account_dialog.to_owned())
                title=Signal::derive(move || dialog_title(locale, stage, mode))
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| dismiss())
            >
                {move || stage_view(&screen)}
            </Panel>
        </Show>
    }
}

/// Built outside the component for the reason above. Every argument is a signal,
/// so this is plumbing rather than state — the state still lives in the dialog.
#[expect(
    clippy::too_many_arguments,
    reason = "every one is a signal the three actions share; grouping them into a \
              struct would be the same list with an extra name in front of it"
)]
fn requests(
    account: Account,
    locale: Signal<Locale>,
    open: RwSignal<bool>,
    saved: RwSignal<Vec<SavedLink>>,
    stage: RwSignal<Stage>,
    mode: RwSignal<Mode>,
    note: RwSignal<Option<&'static str>>,
    error: RwSignal<Option<String>>,
    email: ReadSignal<String>,
    password: ReadSignal<String>,
    confirm: ReadSignal<String>,
    set_password: WriteSignal<String>,
    set_confirm: WriteSignal<String>,
) -> Requests {
    let submit = Action::new_local(move |(): &()| {
        let email = email.get();
        let password = password.get();
        let mode = mode.get();

        // Checked here rather than on the server: the mismatch is a typo in this
        // browser, and the server has no business receiving a second copy of a
        // password to compare — it would be one more place the secret travels
        // and appears in a body that could be logged.
        let mismatch = mode == Mode::SignUp && password != confirm.get();

        async move {
            if mismatch {
                error.set(Some(
                    locale
                        .get_untracked()
                        .strings()
                        .password_mismatch
                        .to_owned(),
                ));
                return;
            }

            if mode == Mode::SignUp {
                // Signing up no longer signs anyone in: there is no session to
                // take, and the address is unconfirmed. What comes back is only
                // an acknowledgement that a message was sent — and the front end
                // must not try to be more specific, because the server
                // deliberately answers the same for an address that already has
                // an account.
                match api::signup(email, password).await {
                    Ok(_) => {
                        error.set(None);
                        note.set(None);
                        set_password.set(String::new());
                        set_confirm.set(String::new());
                        stage.set(Stage::Sent);
                    }
                    Err(message) => error.set(Some(message)),
                }
                return;
            }

            match api::login(email, password).await {
                Ok(response) => {
                    error.set(None);
                    account.user.set(Some(Some(response.id)));
                    open.set(false);
                    // Cleared, but only after the submit event has been and gone
                    // — a manager that has not yet decided whether to offer to
                    // save reads the fields, and emptying them too early makes
                    // the prompt disappear.
                    set_password.set(String::new());
                    set_confirm.set(String::new());

                    // The saved-links import used to run on signup, which is
                    // where a fresh account appeared. It now runs at sign-in,
                    // which is the first moment an account exists to import
                    // into — and it clears the browser list on success, so this
                    // does not repeat on every visit.
                    import_saved(account, saved).await;
                }
                // Deliberately just a message. A sign-in that fails because the
                // address was never confirmed answers the same 401 as a wrong
                // password — telling them apart is the enumeration oracle this
                // flow gives up a 409 to close. The way out for someone who
                // never confirmed is the resend link below, which is offered
                // unconditionally so the offer itself says nothing either.
                Err(message) => error.set(Some(message)),
            }
        }
    });

    // **The transport result is not the address result, and conflating them was a
    // bug.** The server already answers an identical 204 for a known and an
    // unknown address, so the anonymity lives entirely there; nothing is leaked by
    // admitting the request never arrived. Swallowing it only meant a 429 from the
    // e-mail rate limit — one per second, burst of three, so the fourth click —
    // showed "on its way" while nothing was sent.
    let resend = Action::new_local(move |(): &()| {
        let address = email.get();
        async move {
            match api::resend_verification(address).await {
                Ok(()) => {
                    error.set(None);
                    note.set(Some("resend_sent"));
                }
                Err(message) => {
                    note.set(None);
                    error.set(Some(message));
                }
            }
        }
    });

    let forgot = Action::new_local(move |(): &()| {
        let address = email.get();
        async move {
            match api::forgot_password(address).await {
                Ok(()) => {
                    error.set(None);
                    // The wording on that screen stays conditional — "if that
                    // address has an account" — so reaching it still says nothing
                    // about the address.
                    stage.set(Stage::ForgotSent);
                }
                Err(message) => error.set(Some(message)),
            }
        }
    });

    Requests {
        submit,
        resend,
        forgot,
    }
}

/// The windows the range tabs offer. Every one sits inside the 30-day ClickHouse
/// TTL, so none of them ever asks for a stretch the server has already dropped.
const STATS_WINDOWS: [u32; 4] = [7, 14, 21, 28];
const DEFAULT_WINDOW: u32 = 7;

/// The SVG coordinate space the bars are drawn in. The element itself is sized by
/// CSS; these only fix the units, so the maths stays in whole numbers and the
/// aspect ratio is stretched to fill whatever width the dialog gives it.
const CHART_W: u64 = 320;
const CHART_H: u64 = 96;
/// Gap carved out of each day's slot, so neighbouring bars do not touch.
const BAR_GAP: u64 = 3;

/// Height of the rule a zero-click day draws on the baseline.
const EMPTY_MARK: u64 = 2;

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
fn chart(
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

/// The per-link analytics dialog: total, unique, a window switch, and the daily
/// bars. One instance for the whole list — `active` names the open link, or
/// `None` when the dialog is shut.
#[component]
fn LinkStats(active: RwSignal<Option<OwnedLink>>, locale: Signal<Locale>) -> impl IntoView {
    let days = RwSignal::new(DEFAULT_WINDOW);
    // The last payload that came back, kept across window switches: a range change
    // refetches, but the old chart stays on screen until the new one arrives
    // rather than flashing an empty "loading" in between. Cleared only when the
    // open link changes, where a fresh context earns a fresh load.
    let stats = RwSignal::new(None::<ClickStats>);
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    // Which link `stats` currently describes, so the effect can tell a window
    // change (keep the chart) from a link change (drop it).
    let shown = RwSignal::new(None::<String>);
    // The day column under the pointer, read by the bars and the readout below.
    let hovered = RwSignal::new(None::<usize>);

    let load = Action::new_local(move |(code, days): &(String, u32)| {
        let code = code.clone();
        let days = *days;
        async move {
            loading.set(true);
            failed.set(false);
            match api::link_stats(&code, days).await {
                Ok(payload) => stats.set(Some(payload)),
                Err(error) => {
                    leptos::logging::warn!("could not load link stats: {error}");
                    // The old numbers, if any, stay — a failed refresh should not
                    // wipe what was already read.
                    failed.set(true);
                }
            }
            loading.set(false);
        }
    });

    // Re-runs whenever the open link or the window changes, which is exactly when
    // the numbers on screen have gone stale. Closing sets `active` to `None` and
    // the guard bails, so shutting the dialog fires no request.
    Effect::new(move |_| {
        let Some(link) = active.get() else {
            shown.set(None);
            return;
        };

        // A day index only means anything against the axis it came from, and both
        // a new link and a new window are a new axis.
        hovered.set(None);

        // A different link than the one on screen: drop its chart so it does not
        // flash under the new one. A mere window change leaves `stats` in place.
        if shown.get_untracked().as_deref() != Some(link.code.as_str()) {
            shown.set(Some(link.code.clone()));
            stats.set(None);
        }

        load.dispatch((link.code, days.get()));
    });

    view! {
        <Show when=move || active.get().is_some()>
            <Panel
                wide=true
                eyebrow=Signal::derive(move || locale.get().strings().stats_title.to_owned())
                title=Signal::derive(move || {
                    active.get().map_or_default(|link| link.code)
                })
                sub=Signal::derive(move || {
                    active
                        .get()
                        .map_or_default(|link| crate::app::strip_scheme(&link.long_url).to_owned())
                })
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| active.set(None))
            >

                <RangeTabs days=days />

                <div class="panel-body" class:is-loading=move || loading.get()>
                    {move || {
                        let strings = locale.get().strings();
                        // A payload on screen wins over every transient state: a
                        // window switch refetches under it without a flash, and a
                        // failed refresh keeps the last good numbers.
                        if let Some(payload) = stats.get() {
                            if payload.total == 0 {
                                return view! {
                                    <p class="status">{strings.stats_empty}</p>
                                }
                                    .into_any();
                            }
                            let axis: Vec<String> = payload
                                .series
                                .iter()
                                .map(|point| point.at.clone())
                                .collect();

                            return view! {
                                {readout(payload.total, payload.unique, strings)}
                                {chart(&payload.series, strings.stats_title, hovered)}
                                {day_axis(&axis, hovered)}
                                {day_readout(&payload.series, strings, hovered)}
                                {breakdown_view(&payload.breakdown, strings)}
                            }
                                .into_any();
                        }

                        // Nothing read yet for this link: the only time the empty
                        // states show, since after that a payload stays put.
                        status_line(locale.get(), failed.get()).into_any()
                    }}
                </div>
            </Panel>
        </Show>
    }
}

/// One ranked list — a heading and its rows, each with a bar sized against the
/// busiest row.
///
/// The bar is a plain `div` width, not a chart: the values are already sorted, so
/// the bar exists to make the ratio between first and fifth readable at a glance
/// rather than to be measured. `None` for an empty list, so the caller can leave
/// the column out instead of rendering an empty heading.
fn ranked_list(title: &'static str, rows: &[ClickSlice], empty: Option<&'static str>) -> AnyView {
    if rows.is_empty() {
        return empty.map_or_else(
            || ().into_any(),
            |message| {
                view! {
                    <div>
                        <h3 class="rank-title">{title}</h3>
                        <p class="note">{message}</p>
                    </div>
                }
                .into_any()
            },
        );
    }

    let max = rows.iter().map(|row| row.clicks).max().unwrap_or(0).max(1);

    let items: Vec<_> = rows
        .iter()
        .map(|row| {
            // Percentage of the busiest row, floored — whole-number arithmetic,
            // like the charts, and a zero-width bar is simply not drawn.
            let width = row.clicks.saturating_mul(100).checked_div(max).unwrap_or(0);
            // Two owned copies: the attribute and the text node each take one, and
            // a referrer host is short enough that cloning it is cheaper than
            // threading a shared handle through the view macro.
            let value = row.value.clone();
            let title = row.value.clone();
            let clicks = row.clicks.to_string();

            // The measure is a rule *under* the label, not a fill behind it.
            // Behind the text it read as a selection highlight — the eye saw
            // "this row is picked" rather than "this row is bigger".
            view! {
                <li class="rank-row">
                    <span class="rank-line">
                        <span class="rank-value" title=title>{value}</span>
                        <span class="rank-count">{clicks}</span>
                    </span>
                    <span class="rank-measure">
                        <span style=format!("width:{width}%")></span>
                    </span>
                </li>
            }
        })
        .collect();

    view! {
        <div>
            <h3 class="rank-title">{title}</h3>
            <ul class="rank-list">{items}</ul>
        </div>
    }
    .into_any()
}

/// The three ranked lists under a link's chart, plus the bot count.
///
/// The bot line is shown even at zero-ish volumes on purpose. For a shortener the
/// crawlers are not noise — a link pasted into a group chat is fetched by the
/// platform before anyone opens it — so a total that excludes them needs the
/// exclusion visible, or the lists look like they disagree with the total.
fn breakdown_view(breakdown: &ClickBreakdown, strings: &'static Strings) -> impl IntoView {
    // A plain `if`, not `<Show>`: this whole view is rebuilt when a payload
    // arrives, so there is nothing here to react to. `<Show>` would also have to
    // be written around the comparison, because `>` inside the view macro closes
    // the tag it is in.
    let bots = if breakdown.bots > 0 {
        let count = breakdown.bots;
        let unit = if count == 1 {
            strings.bots_excluded_one
        } else {
            strings.bots_excluded_many
        };
        view! { <p class="footnote">{format!("{count} {unit}")}</p> }.into_any()
    } else {
        ().into_any()
    };

    view! {
        <div class="ranks">
            {ranked_list(strings.top_countries, &breakdown.countries, None)}
            {ranked_list(strings.top_devices, &breakdown.devices, None)}
            {ranked_list(
                strings.top_referrers,
                &breakdown.referrers,
                Some(strings.direct_traffic),
            )}
        </div>

        {bots}
    }
}

/// Line colours for the overview, one per link in rank order. Mid-tones chosen to
/// read on both the light and dark background, and exactly eight — the server's
/// `MAX_OVERVIEW_LINKS` — so the index never runs past the palette.
const LINE_COLORS: [&str; 8] = [
    "#d4693a", "#4f9d69", "#4a7fb5", "#b5544a", "#9a6fb0", "#c9a227", "#5aa9a3", "#8a8f98",
];

/// The frame every dialog sits in: the click-away veil, the panel, and a head
/// that is built here rather than supplied.
///
/// Extracted because the two screens had it verbatim, and a modal's semantics are
/// exactly the kind of thing that drifts when copied — one dialog keeping its
/// `aria-modal` while the other loses it is invisible until someone uses a screen
/// reader. `close` is a callback rather than a signal because closing means
/// different things to the callers: one clears which link is open, the other flips
/// a boolean.
#[component]
#[expect(
    clippy::needless_pass_by_value,
    reason = "`ChildrenFn` is a boxed closure the `component` macro requires by \
              value; it is called through `Show`, so the lint reads the indirection \
              as never consuming it. Only surfaced once this became `pub` for the \
              e-mail screens."
)]
pub fn Panel(
    /// What kind of thing this is — "Conta", "Dados do link".
    #[prop(into)]
    eyebrow: Signal<String>,
    /// Which one it is. Also the dialog's accessible name.
    #[prop(into)]
    title: Signal<String>,
    /// Optional third line, for a subject the title cannot carry on its own.
    #[prop(into, optional)]
    sub: Option<Signal<String>>,
    #[prop(into)] close_label: Signal<String>,
    /// Widens the panel for the screens that hold a chart.
    #[prop(optional)]
    wide: bool,
    close: Callback<()>,
    children: ChildrenFn,
) -> impl IntoView {
    view! {
        <div
            class="veil"
            role="presentation"
            on:click=move |_| close.run(())
        ></div>

        <div
            class="panel"
            class:panel--wide=wide
            role="dialog"
            aria-modal="true"
            aria-label=move || title.get()
        >
            // The head is built here rather than passed in, which is what makes
            // this a pattern instead of a wrapper: every dialog gets the same
            // eyebrow, title and close affordance in the same place, and none of
            // them can quietly grow a different one.
            <div class="panel-head">
                <div class="panel-heading">
                    <span class="panel-eyebrow">{move || eyebrow.get()}</span>
                    <h2 class="panel-title">{move || title.get()}</h2>
                    {sub.map(|sub| view! { <span class="panel-sub">{move || sub.get()}</span> })}
                </div>

                <button
                    class="panel-close"
                    type="button"
                    aria-label=move || close_label.get()
                    on:click=move |_| close.run(())
                >
                    "×"
                </button>
            </div>

            {children()}
        </div>
    }
}

/// The 7/14/21/28-day switch, shared by both analytics screens.
///
/// Extracted rather than repeated: the two dialogs offer the same windows for the
/// same reason (the 30-day TTL), so a change to the set belongs in one place.
#[component]
fn RangeTabs(days: RwSignal<u32>) -> impl IntoView {
    view! {
        <div class="segment" role="tablist">
            {STATS_WINDOWS
                .into_iter()
                .map(|window| {
                    view! {
                        <button
                            class="segment-option"
                            class:active=move || days.get() == window
                            type="button"
                            role="tab"
                            aria-selected=move || {
                                if days.get() == window { "true" } else { "false" }
                            }
                            on:click=move |_| days.set(window)
                        >
                            {format!("{window}d")}
                        </button>
                    }
                })
                .collect::<Vec<_>>()}
        </div>
    }
}

/// The one-line placeholder both screens show before anything has been read: the
/// error if the first fetch failed, otherwise the loading notice.
fn status_line(locale: Locale, failed: bool) -> impl IntoView {
    let strings = locale.strings();
    let message = if failed {
        strings.stats_error
    } else {
        strings.stats_loading
    };

    view! { <p class="status">{message}</p> }
}

/// `dd/mm` out of an RFC 3339 day-start, by slice rather than a date parser.
///
/// The string is server-produced and always the same shape, and pulling in a
/// wasm date library to read two fixed offsets out of it would cost more than the
/// whole chart. `.get()` keeps it total: a malformed value renders empty instead
/// of panicking.
fn day_label(iso: &str) -> String {
    let day = iso.get(8..10).unwrap_or("");
    let month = iso.get(5..7).unwrap_or("");
    format!("{day}/{month}")
}

/// The stacked height of each day: every link's clicks for that index, summed.
///
/// Both the chart and the legend need it — the chart to scale the bars, the
/// legend to name the number under the pointer — and they need the *same* one.
/// Written twice they would drift, and a legend disagreeing with the bar above
/// it is the kind of bug nobody reports because it just looks like a rounding
/// error.
///
/// The axis length comes from the first link rather than from `days`: every
/// link's `clicks` is dense and the same length by contract, and a link's own
/// series is what the chart actually indexes.
fn day_totals(links: &[OverviewLink]) -> Vec<u64> {
    let axis = links.first().map_or(0, |link| link.clicks.len());

    (0..axis)
        .map(|index| {
            links.iter().fold(0_u64, |sum, link| {
                sum.saturating_add(link.clicks.get(index).copied().unwrap_or(0))
            })
        })
        .collect()
}

/// A link's share of one day, in chart units.
///
/// Floored at 1 for any non-zero count so a single click stays a visible sliver
/// on a day somebody else dominates. Rounding it away would show a click that
/// the legend then insists happened.
fn band_height(clicks: u64, max: u64) -> u64 {
    if clicks == 0 {
        return 0;
    }

    clicks
        .saturating_mul(CHART_H)
        .checked_div(max)
        .unwrap_or(0)
        .max(1)
}

/// The two figures every stats screen opens with.
///
/// Shared because both dialogs ask the same question and answered it with the
/// same markup written twice. Identical is worth naming.
fn readout(total: u64, unique: u64, strings: &'static Strings) -> impl IntoView {
    view! {
        <div class="readout">
            <span class="readout-figure">{total.to_string()}</span>
            <span class="readout-unit">{strings.stats_total}</span>
            <span class="readout-aside">{format!("{unique} {}", strings.stats_unique)}</span>
        </div>
    }
}

/// One stacked bar per day, segmented by link.
///
/// **This was a line per link and the lines hid each other.** Two links with one
/// click on the same day drew the identical path, and the one underneath simply
/// was not there. With up to eight links that is not an edge case: most links
/// carry similar, low traffic, so the collisions are the normal reading. No
/// palette fixes it — two equal values occupy the same pixel whatever colour
/// they are.
///
/// Stacking removes the collision structurally, because a segment sits on top of
/// the one before it rather than over it. It also answers the question this
/// screen is named for: the bar's height is the day's total across every link,
/// and the segments are what made it up.
///
/// What it gives up is comparing two links against each other — only the bottom
/// segment has a common baseline. That is the right trade here, because
/// comparing one link's shape is what the single-link dialog already does well.
///
/// Bars rather than lines for a second reason: these are daily counts, discrete
/// buckets, and a line between two days claims a value at noon that nobody
/// measured. The single-link chart has always drawn bars; this now matches it.
fn overview_chart(
    links: &[OverviewLink],
    aria: &'static str,
    hovered: RwSignal<Option<usize>>,
) -> impl IntoView {
    let axis = links.first().map_or(0, |link| link.clicks.len());

    // The tallest stack, not the busiest single link: the bars are totals now, so
    // scaling to a link's own maximum would push every stack off the top.
    let totals = day_totals(links);
    let max = totals.iter().copied().max().unwrap_or(0).max(1);

    let count = u64::try_from(axis).unwrap_or(0);
    let slot = CHART_W.checked_div(count).unwrap_or(CHART_W);
    let bar_w = slot.saturating_sub(BAR_GAP).max(1);

    let stacks: Vec<_> = (0..axis)
        .map(|index| {
            let offset = u64::try_from(index).unwrap_or(0);
            let x = slot.saturating_mul(offset);
            let empty = totals.get(index).copied().unwrap_or(0) == 0;

            // Walked from the baseline up, each segment starting where the last
            // one ended. `top` carries that running edge; heights are floored at
            // 1 so a single click is a visible sliver rather than a rounded-away
            // nothing on a day someone else dominates.
            let mut top = CHART_H;
            let segments: Vec<_> = links
                .iter()
                .enumerate()
                .filter_map(|(rank, link)| {
                    let clicks = link.clicks.get(index).copied().unwrap_or(0);
                    if clicks == 0 {
                        return None;
                    }

                    let height = band_height(clicks, max);
                    let y = top.saturating_sub(height);
                    top = y;

                    let color = LINE_COLORS.get(rank).copied().unwrap_or("#8a8f98");
                    Some(view! {
                        <rect
                            class="plot-band"
                            x=x.to_string()
                            y=y.to_string()
                            width=bar_w.to_string()
                            height=height.to_string()
                            fill=color
                        ></rect>
                    })
                })
                .collect();

            // A day nobody clicked draws a rule on the baseline rather than
            // nothing, the same as the single-link chart: for a window where most
            // days are quiet, that is the difference between "nobody clicked" and
            // "the chart is broken".
            let blank = empty.then(|| {
                view! {
                    <rect
                        class="plot-bar is-empty"
                        x=x.to_string()
                        y=CHART_H.saturating_sub(EMPTY_MARK).to_string()
                        width=bar_w.to_string()
                        height=EMPTY_MARK.to_string()
                    ></rect>
                }
            });

            view! {
                <g>
                    {segments}
                    {blank}
                    // The full slot, not the bar's width: sized to the bar it
                    // would leave the gap between bars dead, and the legend would
                    // blank out as the pointer crossed it.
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
            // Same reason as the single-link chart: a per-column `mouseleave`
            // fires as the pointer crosses into the next one, blanking the legend
            // for a frame on every boundary.
            on:mouseleave=move |_| hovered.set(None)
        >
            <line class="plot-grid" x1="0" y1="24" x2=CHART_W.to_string() y2="24" />
            <line class="plot-grid" x1="0" y1="48" x2=CHART_W.to_string() y2="48" />
            <line class="plot-grid" x1="0" y1="72" x2=CHART_W.to_string() y2="72" />
            {stacks}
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

/// The day axis under a chart, one label per column. Shared by both screens.
///
/// Outside the SVG on purpose: the charts stretch with `preserveAspectRatio` none,
/// which would squash text drawn inside them. The full `dd/mm` goes in the hover
/// readout; the axis carries the day alone so eight of them fit.
fn day_axis(days: &[String], hovered: RwSignal<Option<usize>>) -> impl IntoView {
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
fn day_readout(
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

/// The legend, doubling as the hover readout.
///
/// With no day hovered each row shows the link's total over the window; hovering a
/// day swaps every row to that day's exact count, under a heading naming the day.
/// One structure rather than a floating tooltip: a tooltip positioned over a
/// stretched viewBox is fiddly, and the numbers are more readable in a fixed place
/// than chasing the pointer.
fn overview_legend(
    links: &[OverviewLink],
    days: &[String],
    strings: &'static Strings,
    hovered: RwSignal<Option<usize>>,
) -> impl IntoView {
    let items: Vec<_> = links
        .iter()
        .enumerate()
        .map(|(rank, link)| {
            let color = LINE_COLORS.get(rank).copied().unwrap_or("#8a8f98");
            let code = link.code.clone();
            let total = link.total;
            let clicks = link.clicks.clone();
            view! {
                <li class="legend-item">
                    <svg class="legend-swatch" viewBox="0 0 10 10" aria-hidden="true">
                        <rect width="10" height="10" rx="2" fill=color></rect>
                    </svg>
                    <span class="legend-code">{code}</span>
                    <span class="legend-total">
                        {move || {
                            hovered
                                .get()
                                .map_or_else(
                                    || total.to_string(),
                                    |index| clicks.get(index).copied().unwrap_or(0).to_string(),
                                )
                        }}
                    </span>
                </li>
            }
        })
        .collect();

    let days = days.to_owned();

    // The stacked height, so the sentence names the same number the bar draws.
    // It used to stop at the date, which left the one figure the chart is built
    // around readable only by eye.
    let totals = day_totals(links);

    view! {
        <div class="trace-wrap">
            <span class="trace">
                {move || {
                    hovered
                        .get()
                        .and_then(|index| {
                            days.get(index)
                                .map(|iso| {
                                    format!(
                                        "{} · {} {}",
                                        day_label(iso),
                                        totals.get(index).copied().unwrap_or(0),
                                        strings.stats_day_clicks,
                                    )
                                })
                        })
                }}
            </span>
            <ul class="legend">{items}</ul>
        </div>
    }
}

/// The aggregate dashboard: every one of the account's links on one axis. Opened
/// from the list header, it shares the per-link dialog's window switch and its
/// no-flash refetch.
#[component]
fn OverviewChart(open: RwSignal<bool>, locale: Signal<Locale>) -> impl IntoView {
    let days = RwSignal::new(DEFAULT_WINDOW);
    let data = RwSignal::new(None::<OverviewStats>);
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    // Which day column the pointer is over, `None` when it is off the chart. The
    // legend reads it to swap totals for that day's exact counts.
    let hovered = RwSignal::new(None::<usize>);

    let load = Action::new_local(move |days: &u32| {
        let days = *days;
        async move {
            loading.set(true);
            failed.set(false);
            match api::overview(days).await {
                Ok(payload) => data.set(Some(payload)),
                Err(error) => {
                    leptos::logging::warn!("could not load overview: {error}");
                    failed.set(true);
                }
            }
            loading.set(false);
        }
    });

    // Fetches while the panel is open, and refetches on a window change under the
    // current chart. Closing reads `open` as false and bails.
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        // A day index only means anything against the axis it came from, and a
        // different window is a different axis.
        hovered.set(None);
        load.dispatch(days.get());
    });

    view! {
        <Show when=move || open.get()>
            <Panel
                wide=true
                eyebrow=Signal::derive(move || {
                    locale.get().strings().vault_account_title.to_owned()
                })
                title=Signal::derive(move || locale.get().strings().overview_title.to_owned())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| open.set(false))
            >

                <RangeTabs days=days />

                <div class="panel-body" class:is-loading=move || loading.get()>
                    {move || {
                        let strings = locale.get().strings();
                        if let Some(payload) = data.get() {
                            if payload.links.is_empty() {
                                return view! {
                                    <p class="status">{strings.stats_empty}</p>
                                }
                                    .into_any();
                            }
                            return view! {
                                // The same figures the single-link dialog opens
                                // with. This screen had none of them, which left
                                // the more informative of the two answering fewer
                                // questions than the narrower one.
                                {readout(payload.total, payload.unique, strings)}
                                {overview_chart(&payload.links, strings.overview_title, hovered)}
                                {day_axis(&payload.days, hovered)}
                                {overview_legend(&payload.links, &payload.days, strings, hovered)}
                                {breakdown_view(&payload.breakdown, strings)}
                            }
                                .into_any();
                        }

                        status_line(locale.get(), failed.get()).into_any()
                    }}
                </div>
            </Panel>
        </Show>
    }
}

/// Minting, listing and revoking the account's API tokens.
///
/// The secret lives in a signal here and nowhere else — not in the list, not in
/// storage. Closing the dialog drops it, which mirrors the server: it kept a
/// digest and cannot produce the token again either. That is why the warning
/// beside it is a sentence and not a hint.
#[component]
fn TokensDialog(open: RwSignal<bool>, locale: Signal<Locale>) -> impl IntoView {
    let tokens = RwSignal::new(Vec::<ApiTokenSummary>::new());
    let failed = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    // The freshly minted secret, shown once. Cleared when the dialog closes.
    let secret = RwSignal::new(None::<String>);
    let copied = RwSignal::new(false);

    let reload = Action::new_local(move |(): &()| async move {
        match api::list_tokens().await {
            Ok(list) => {
                tokens.set(list);
                failed.set(false);
            }
            Err(error) => {
                leptos::logging::warn!("could not load tokens: {error}");
                failed.set(true);
            }
        }
    });

    let create = Action::new_local(move |(): &()| {
        let wanted = name.get().trim().to_owned();
        async move {
            if wanted.is_empty() {
                return;
            }

            match api::create_token(wanted).await {
                Ok(created) => {
                    secret.set(Some(created.secret));
                    copied.set(false);
                    name.set(String::new());
                    reload.dispatch(());
                }
                Err(error) => leptos::logging::warn!("could not create token: {error}"),
            }
        }
    });

    let revoke = Action::new_local(move |id: &i64| {
        let id = *id;
        async move {
            match api::revoke_token(id).await {
                Ok(()) => {
                    reload.dispatch(());
                }
                Err(error) => leptos::logging::warn!("could not revoke token: {error}"),
            }
        }
    });

    Effect::new(move |_| {
        if open.get() {
            reload.dispatch(());
        }
    });

    let pending = create.pending();

    view! {
        <Show when=move || open.get()>
            <Panel
                eyebrow=Signal::derive(move || locale.get().strings().account_dialog.to_owned())
                title=Signal::derive(move || locale.get().strings().tokens_title.to_owned())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| {
                    // Dropping the secret on close is the point, not tidiness:
                    // leaving it on screen would make it look recoverable.
                    secret.set(None);
                    open.set(false);
                })
            >

                {move || {
                    secret
                        .get()
                        .map(|value| {
                            let strings = locale.get().strings();
                            // Two owners: the macro moves what it renders, so the
                            // element and the click handler each need their own.
                            let shown = value.clone();
                            view! {
                                <div class="secret" role="alert">
                                    <div class="secret-row">
                                        <code class="secret-value">{shown}</code>
                                        <button
                                            class="btn btn--quiet secret-copy"
                                            type="button"
                                            on:click=move |_| {
                                                copy_to_clipboard(&value);
                                                copied.set(true);
                                            }
                                        >
                                            {move || {
                                                let strings = locale.get().strings();
                                                if copied.get() { strings.copied } else { strings.copy }
                                            }}
                                        </button>
                                    </div>
                                    <p class="secret-warning">{strings.tokens_secret_warning}</p>
                                </div>
                            }
                        })
                }}

                <form
                    class="panel-foot"
                    on:submit=move |ev| {
                        ev.prevent_default();
                        create.dispatch(());
                    }
                >
                    <label class="field" for="token-name">
                        <span class="field-label">
                            {move || locale.get().strings().tokens_name_label}
                        </span>
                        <input
                            id="token-name"
                            class="field-input"
                            type="text"
                            required
                            maxlength=MAX_TOKEN_NAME_LEN.to_string()
                            placeholder=move || locale.get().strings().tokens_name_placeholder
                            prop:value=move || name.get()
                            on:input:target=move |ev| name.set(ev.target().value())
                        />
                    </label>

                    <button
                        class="btn"
                        type="submit"
                        disabled=move || pending.get() || name.get().trim().is_empty()
                    >
                        {move || {
                            let strings = locale.get().strings();
                            if pending.get() { strings.tokens_creating } else { strings.tokens_create }
                        }}
                    </button>
                </form>

                <div class="panel-body">
                    {move || {
                        let strings = locale.get().strings();

                        if failed.get() {
                            return view! { <p class="status">{strings.tokens_error}</p> }
                                .into_any();
                        }

                        let list = tokens.get();
                        if list.is_empty() {
                            return view! { <p class="status">{strings.tokens_empty}</p> }
                                .into_any();
                        }

                        let rows: Vec<_> = list
                            .into_iter()
                            .map(|token| {
                                let id = token.id;
                                let used = token
                                    .last_used_at
                                    .as_deref()
                                    .map_or_else(
                                        || strings.tokens_never_used.to_owned(),
                                        |at| format!("{} {}", strings.tokens_used_prefix, day_label(at)),
                                    );
                                let created = format!(
                                    "{} {}",
                                    strings.tokens_created_prefix,
                                    day_label(&token.created_at),
                                );

                                view! {
                                    <li class="row">
                                        <span class="row-name">{token.name}</span>
                                        <span class="row-meta">{created}" · "{used}</span>
                                        <button
                                            class="btn--quiet"
                                            type="button"
                                            on:click=move |_| {
                                                revoke.dispatch(id);
                                            }
                                        >
                                            {strings.tokens_revoke}
                                        </button>
                                    </li>
                                }
                            })
                            .collect();

                        view! { <ul class="rows">{rows}</ul> }.into_any()
                    }}
                </div>
            </Panel>
        </Show>
    }
}

/// The account's links, replacing the browser list once signed in.
#[component]
pub fn AccountVault(account: Account, locale: Signal<Locale>) -> impl IntoView {
    // Names the link whose stats are open, `None` when the dialog is shut. Lifted
    // to the list so one dialog serves every row instead of one per item.
    let active = RwSignal::new(None::<OwnedLink>);
    // Whether the aggregate overview panel is open.
    let overview_open = RwSignal::new(false);
    let more = Action::new_local(move |(): &()| async move { account.load_more().await });

    view! {
        <section class="vault">
            <div class="vault-head">
                // Sign out and sign-out-everywhere both live in the top-bar menu
                // now, so the header carries the title and the overview affordance.
                <h2 class="vault-title">
                    {move || locale.get().strings().vault_account_title}
                </h2>
                <Show when=move || !account.links.read().is_empty()>
                    <button
                        class="btn--quiet"
                        type="button"
                        on:click=move |_| overview_open.set(true)
                    >
                        {move || locale.get().strings().overview_open}
                    </button>
                </Show>
            </div>

            <Show when=move || account.imported.get()>
                <p class="vault-note">{move || locale.get().strings().import_note}</p>
            </Show>

            <Show
                when=move || !account.links.read().is_empty()
                fallback=move || {
                    view! {
                        <p class="vault-empty">
                            {move || locale.get().strings().vault_account_empty}
                        </p>
                    }
                }
            >
                <ul class="vault-list">
                    <For
                        each=move || account.links.get()
                        key=|link| link.code.clone()
                        let:link
                    >
                        {
                            // Computed before the view so the full URL can move
                            // into `title` instead of being cloned for it.
                            let target = crate::app::strip_scheme(&link.long_url).to_owned();
                            // Kept whole for the stats button, which needs the
                            // code and destination the dialog shows.
                            let full = link.clone();
                            view! {
                                <li class="vault-item">
                                    <a
                                        class="vault-code"
                                        href=link.short_url
                                        target="_blank"
                                        rel="noreferrer"
                                    >
                                        {link.code}
                                    </a>
                                    <span class="vault-target" title=link.long_url>
                                        {target}
                                    </span>
                                    <button
                                        class="btn--quiet"
                                        type="button"
                                        aria-label=move || locale.get().strings().stats_open
                                        title=move || locale.get().strings().stats_open
                                        on:click=move |_| active.set(Some(full.clone()))
                                    >
                                        {move || locale.get().strings().stats_open}
                                    </button>
                                </li>
                            }
                        }
                    </For>
                </ul>
            </Show>

            <Show when=move || account.cursor.get().is_some()>
                <button
                    class="btn--link"
                    type="button"
                    on:click=move |_| {
                        more.dispatch(());
                    }
                >
                    {move || locale.get().strings().load_more}
                </button>
            </Show>

            <LinkStats active=active locale=locale />
            <OverviewChart open=overview_open locale=locale />
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::{OverviewLink, band_height, day_totals};
    use crate::account::CHART_H;

    fn link(code: &str, clicks: &[u64]) -> OverviewLink {
        OverviewLink {
            code: code.to_owned(),
            short_url: String::new(),
            total: clicks.iter().copied().sum(),
            clicks: clicks.to_vec(),
        }
    }

    /// The case the chart was rewritten for. Two links with one click on the
    /// same day used to draw the identical line and one of them vanished;
    /// stacked, that day is worth two and both segments are on screen.
    #[test]
    fn a_day_two_links_share_sums_instead_of_hiding_one() {
        let links = [link("aaa", &[0, 1, 0]), link("bbb", &[0, 1, 0])];

        assert_eq!(day_totals(&links), vec![0, 2, 0]);
    }

    #[test]
    fn totals_follow_the_axis_even_when_a_link_is_silent() {
        let links = [link("aaa", &[3, 0, 1]), link("bbb", &[0, 0, 0])];

        assert_eq!(day_totals(&links), vec![3, 0, 1]);
    }

    #[test]
    fn no_links_means_no_axis() {
        assert_eq!(day_totals(&[]), Vec::<u64>::new());
    }

    /// A short series must not read values off the end of the axis. The lints
    /// deny indexing here, and this is why: the contract says every link is the
    /// same length, and a chart is not the place to find out it was broken.
    #[test]
    fn a_short_series_counts_as_zero_rather_than_panicking() {
        let links = [link("aaa", &[1, 1, 1]), link("bbb", &[5])];

        assert_eq!(day_totals(&links), vec![6, 1, 1]);
    }

    #[test]
    fn a_full_day_fills_the_plot_and_half_fills_half() {
        assert_eq!(band_height(10, 10), CHART_H);
        assert_eq!(band_height(5, 10), CHART_H / 2);
    }

    /// One click on a day someone else dominates rounds to zero by arithmetic.
    /// Drawing nothing would deny a click the legend goes on to report, so the
    /// band is floored at one unit.
    #[test]
    fn a_single_click_stays_visible_under_a_busy_day() {
        assert_eq!(band_height(1, 10_000), 1);
    }

    #[test]
    fn no_clicks_draws_nothing() {
        assert_eq!(band_height(0, 10), 0);
        assert_eq!(band_height(0, 0), 0);
    }
}
