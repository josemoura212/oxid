//! The account control in the top bar.

use leptos::{ev, html, prelude::*};

use super::{Account, Shelf};
use crate::{
    api::{self, Failure},
    i18n::Locale,
    icon::{Glyph, Icon},
    vault::focus_on,
};

const CORNER_ID: &str = "account-button";

/// Signing in or out takes away the control that had the focus. A frame later the
/// button that replaced it is in the page.
pub(super) fn focus_corner() {
    request_animation_frame(|| {
        // Anything else that has the focus by now was chosen by the person.
        if document()
            .active_element()
            .is_none_or(|focused| focused.tag_name() == "BODY")
        {
            focus_on(CORNER_ID);
        }
    });
}

#[component]
pub fn AccountButton(
    account: Account,
    locale: Signal<Locale>,
    open: RwSignal<bool>,
) -> impl IntoView {
    let session = Memo::new(move |_| account.user.get().map(|user| user.is_some()));

    move || match session.get() {
        // Holds the place of the button without offering "sign in" to someone
        // who may already be signed in.
        None => view! {
            <button class="btn btn--secondary account-slot" type="button" disabled=true>
                {move || locale.get().strings().sign_in}
            </button>
        }
        .into_any(),
        Some(false) => view! {
            <button
                id=CORNER_ID
                class="btn btn--secondary"
                type="button"
                on:click=move |_| open.set(true)
            >
                {move || locale.get().strings().sign_in}
            </button>
        }
        .into_any(),
        Some(true) => view! { <AccountMenu account=account locale=locale /> }.into_any(),
    }
}

/// A disclosure, not an ARIA menu: its items are ordinary buttons reached with Tab.
#[component]
fn AccountMenu(account: Account, locale: Signal<Locale>) -> impl IntoView {
    let expanded = RwSignal::new(false);
    let trigger = NodeRef::<html::Button>::new();

    // On the window because Safari does not focus a clicked button, so the key
    // may never pass through the menu.
    let escape = window_event_listener(ev::keydown, move |event| {
        if event.key() == "Escape" && expanded.get_untracked() {
            expanded.set(false);
            if let Some(button) = trigger.get_untracked() {
                let _outcome = button.focus();
            }
        }
    });
    on_cleanup(move || escape.remove());

    view! {
        <div class="account-menu">
            <button
                id=CORNER_ID
                class="account-trigger"
                type="button"
                aria-expanded=move || if expanded.get() { "true" } else { "false" }
                aria-controls="account-menu-list"
                node_ref=trigger
                on:click=move |_| expanded.update(|open| *open = !*open)
            >
                <span class="account-trigger__label">
                    {move || {
                        account
                            .email
                            .get()
                            .unwrap_or_else(|| locale.get().strings().account_menu.to_owned())
                    }}
                </span>
                <Icon glyph=Glyph::Down class="icon account-trigger__chev" />
            </button>

            <Show when=move || expanded.get()>
                <div
                    class="account-veil"
                    aria-hidden="true"
                    on:click=move |_| expanded.set(false)
                ></div>
            </Show>

            <AccountDropdown account=account locale=locale expanded=expanded />
        </div>
    }
}

#[component]
fn AccountDropdown(
    account: Account,
    locale: Signal<Locale>,
    expanded: RwSignal<bool>,
) -> impl IntoView {
    let go = move |screen: Shelf| {
        expanded.set(false);
        account.shelf.set(screen);
    };

    view! {
        <div id="account-menu-list" class="account-dropdown" hidden=move || !expanded.get()>
            {move || {
                account
                    .email
                    .get()
                    .map(|email| view! { <p class="account-dropdown__email">{email}</p> })
            }}
            <ul class="account-dropdown__list">
                <Show when=move || account.domains_open.get()>
                    <li>
                        <button
                            class="account-dropdown__item"
                            type="button"
                            on:click=move |_| go(Shelf::Domains)
                        >
                            {move || locale.get().strings().domains_title}
                        </button>
                    </li>
                </Show>
                <li>
                    <button
                        class="account-dropdown__item"
                        type="button"
                        on:click=move |_| go(Shelf::Tokens)
                    >
                        {move || locale.get().strings().tokens_menu}
                    </button>
                </li>
                <li class="account-dropdown__sep" aria-hidden="true"></li>
                <SignOutItems account=account locale=locale expanded=expanded />
            </ul>
        </div>
    }
}

/// The two ways out. The page only turns anonymous once the server says the
/// session is over.
#[component]
fn SignOutItems(
    account: Account,
    locale: Signal<Locale>,
    expanded: RwSignal<bool>,
) -> impl IntoView {
    let refused = RwSignal::new(None::<Failure>);

    let leave = Action::new_local(move |everywhere: &bool| {
        let everywhere = *everywhere;
        async move {
            refused.set(None);
            let answer = if everywhere {
                api::logout_all().await
            } else {
                api::logout().await
            };
            // The session was over before the request, so the others were not ended.
            let unconfirmed = everywhere && answer.is_err();
            match answer {
                Err(error) if !error.is_signed_out() => {
                    leptos::logging::warn!("could not sign out: {error}");
                    refused.set(Some(error));
                    // Closed while waiting, the failure would go unseen.
                    expanded.set(true);
                }
                // A session that was already over is signed out just the same.
                Ok(()) | Err(_) => {
                    account.leave();
                    if unconfirmed {
                        account.expired.set(true);
                    }
                    focus_corner();
                }
            }
        }
    });
    let pending = leave.pending();

    view! {
        <li>
            <button
                class="account-dropdown__item"
                type="button"
                disabled=move || pending.get()
                on:click=move |_| {
                    leave.dispatch(false);
                }
            >
                {move || locale.get().strings().sign_out}
            </button>
        </li>
        <li>
            <button
                class="account-dropdown__item"
                type="button"
                disabled=move || pending.get()
                on:click=move |_| {
                    leave.dispatch(true);
                }
            >
                {move || locale.get().strings().sign_out_all}
            </button>
        </li>
        {move || {
            refused
                .get()
                .map(|failure| {
                    view! {
                        <li>
                            <p class="form-error" role="alert">
                                <Icon glyph=Glyph::Alert />
                                <span>{locale.get().failure(&failure)}</span>
                            </p>
                        </li>
                    }
                })
        }}
    }
}
