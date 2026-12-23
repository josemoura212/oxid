//! The page: a form that never leaves on the left, a list or a screen on the
//! right.

use std::time::Duration;

use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    account::{Account, AccountButton, AccountDialog, AccountShelf},
    api,
    i18n::Locale,
    inbox::{Arrival, ResetScreen, VerifyScreen, arrival},
    shortener::Shortener,
    storage,
    vault::BrowserVault,
};

#[component]
pub fn App() -> impl IntoView {
    let locale = RwSignal::new(Locale::resolve());
    let links = RwSignal::new(storage::load());
    // A flag, not a message: the text has to follow the language, and a string
    // stored at failure time would stay in whatever locale was active then.
    let storage_failed = RwSignal::new(false);

    let account = Account::new();
    let dialog_open = RwSignal::new(false);

    // Read once, at mount. Both of these arrive as a query on the site root
    // rather than a path of their own — there is no router here, and nginx
    // refuses to serve `index.html` for unknown paths on purpose. See
    // `crate::inbox`.
    let arrived = arrival();

    // The static HTML declares one language, and screen readers pronounce by it.
    Effect::new(move |_| apply_to_document(locale.get()));

    Effect::new(move |_| spawn_local(restore_session(account)));
    follow_other_tabs(account);

    view! {
        <header class="site-header">
            <div class="site-header__inner">
                <a class="brand" href="/">
                    "Oxid"
                </a>
                <nav
                    class="header-nav"
                    aria-label=move || locale.get().strings().nav_label
                >
                    <LanguagePicker locale=locale />
                    <a
                        class="header-link"
                        href="https://github.com/josemoura212/oxid"
                        target="_blank"
                        rel="noreferrer"
                    >
                        "GitHub"
                    </a>
                    <AccountButton account=account locale=locale.into() open=dialog_open />
                </nav>
            </div>
        </header>

        <main class="workbench">
            <section class="bench-tool" aria-labelledby="page-title">
                <div class="bench-tool__sticky">
                    <Shortener
                        account=account
                        links=links
                        storage_failed=storage_failed
                        locale=locale.into()
                    />
                </div>
            </section>

            // Signed in, the shelf names itself: its region already carries the label.
            <section
                class="bench-shelf"
                aria-labelledby=move || (!account.signed_in()).then_some("shelf-title")
            >
                <div class="bench-shelf__inner">
                    <Show
                        when=move || account.signed_in()
                        fallback=move || {
                            view! {
                                <Show when=move || account.expired.get()>
                                    <p class="notice" role="alert">
                                        {move || locale.get().strings().error_signed_out}
                                    </p>
                                </Show>
                                <BrowserVault
                                    links=links
                                    storage_failed=storage_failed
                                    locale=locale.into()
                                />
                            }
                        }
                    >
                        <AccountShelf account=account locale=locale.into() />
                    </Show>
                </div>
            </section>
        </main>

        <AccountDialog
            account=account
            locale=locale.into()
            open=dialog_open
            saved=links
        />

        {match arrived {
            Some(Arrival::Verify(token)) => {
                view! { <VerifyScreen token=token locale=locale.into() sign_in=dialog_open /> }.into_any()
            }
            Some(Arrival::Reset(token)) => {
                view! { <ResetScreen token=token locale=locale.into() sign_in=dialog_open /> }.into_any()
            }
            None => ().into_any(),
        }}
    }
}

const SESSION_RETRY: Duration = Duration::from_secs(10);

async fn restore_session(account: Account) {
    let shown = account.user.get_untracked();
    let answer = api::session().await;
    // Somebody signed in while the answer was on its way.
    if account.user.get_untracked() != shown {
        return;
    }

    match answer {
        Ok(user) => {
            account.user.set(Some(user));
            if user.is_some() {
                account.load().await;
            }
        }
        // Treated as anonymous: the endpoint being unreachable is not a reason to
        // block a page whose main feature needs no account.
        Err(error) => {
            leptos::logging::warn!("could not read the session: {error}");
            account.user.set(Some(None));
            // The session may still be open, and "sign in" on screen says it is not.
            set_timeout(
                move || {
                    if account.user.get_untracked() == Some(None) {
                        spawn_local(restore_session(account));
                    }
                },
                SESSION_RETRY,
            );
        }
    }
}

/// Another tab can sign in or out. Unnoticed, links made here would go to an account
/// this page does not show.
fn follow_other_tabs(account: Account) {
    let _listener = window_event_listener(ev::focus, move |_| {
        let Some(shown) = account.user.get_untracked() else {
            return;
        };
        spawn_local(async move {
            match api::session().await {
                // The refused call is what brings up the notice.
                Ok(None) => account.reload().await,
                Ok(user) if user != shown && account.user.get_untracked() == Some(shown) => {
                    let _outcome = window().location().reload();
                }
                Ok(_) | Err(_) => {}
            }
        });
    });
}

#[component]
fn LanguagePicker(locale: RwSignal<Locale>) -> impl IntoView {
    let options = [Locale::PtBr, Locale::En];

    view! {
        <div
            class="lang-switch"
            role="group"
            aria-label=move || locale.get().strings().language_group
        >
            {options
                .into_iter()
                .map(|option| {
                    let active = move || locale.get() == option;
                    view! {
                        <button
                            class="lang-switch__btn"
                            type="button"
                            aria-pressed=move || if active() { "true" } else { "false" }
                            on:click=move |_| {
                                locale.set(option);
                                option.remember();
                            }
                        >
                            {option.label()}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// Keeps `lang`, the tab title and the description in step with the choice.
/// Every step is best-effort: a missing element means a slightly stale tab, not
/// a broken page.
fn apply_to_document(locale: Locale) {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return;
    };

    if let Some(root) = document.document_element() {
        let _outcome = root.set_attribute("lang", locale.tag());
    }

    document.set_title(locale.strings().document_title);

    if let Ok(Some(meta)) = document.query_selector("meta[name='description']") {
        let _outcome = meta.set_attribute("content", locale.strings().document_description);
    }
}
