//! The right-hand side of the page once somebody is signed in.

use leptos::{html, prelude::*};
use oxid_shared::OwnedLink;

use super::{
    Account, domains::Domains, links::AccountVault, overview::Overview, stats::LinkStats,
    tokens::Tokens,
};
use crate::{
    i18n::Locale,
    icon::{Glyph, Icon},
};

/// Which screen is showing there. The form on the left never leaves.
#[derive(Debug, Clone, Default)]
pub enum Shelf {
    #[default]
    Links,
    Stats(OwnedLink),
    Overview,
    Domains,
    Tokens,
}

#[component]
pub fn AccountShelf(account: Account, locale: Signal<Locale>) -> impl IntoView {
    let region = NodeRef::<html::Div>::new();

    // The control that had the focus is gone once the screen changes, so the
    // focus follows to the new one. Not on the first run: loading the page must
    // not take it away from the URL field.
    Effect::new(move |shown: Option<()>| {
        account.shelf.track();
        if shown.is_some()
            && let Some(region) = region.get_untracked()
        {
            let _outcome = region.focus();
        }
    });

    view! {
        <div
            class="shelf-region"
            tabindex="-1"
            role="region"
            aria-labelledby="shelf-title"
            node_ref=region
        >
            {move || match account.shelf.get() {
                Shelf::Links => view! { <AccountVault account=account locale=locale /> }.into_any(),
                Shelf::Stats(link) => {
                    view! { <LinkStats link=link account=account locale=locale /> }.into_any()
                }
                Shelf::Overview => view! { <Overview account=account locale=locale /> }.into_any(),
                Shelf::Domains => view! { <Domains account=account locale=locale /> }.into_any(),
                Shelf::Tokens => view! { <Tokens account=account locale=locale /> }.into_any(),
            }}
        </div>
    }
}

/// The top of every screen opened over the link list: the way back, and the title
/// that names the region.
#[component]
pub(super) fn ShelfHead(
    account: Account,
    locale: Signal<Locale>,
    #[prop(into)] title: Signal<String>,
    /// One line under the title.
    #[prop(into, optional)]
    subtitle: Option<Signal<String>>,
    /// What the screen is for, in a sentence or two.
    #[prop(into, optional)]
    intro: Option<Signal<String>>,
) -> impl IntoView {
    view! {
        <div class="shelf-head">
            <button
                class="back-link"
                type="button"
                on:click=move |_| account.shelf.set(Shelf::Links)
            >
                <Icon glyph=Glyph::Back />
                <span>{move || locale.get().strings().vault_account_title}</span>
            </button>
            <h2 id="shelf-title" class="shelf-title">
                {move || title.get()}
            </h2>
            {subtitle.map(|line| view! { <p class="shelf-subtitle">{move || line.get()}</p> })}
            {intro.map(|text| view! { <p class="shelf-intro">{move || text.get()}</p> })}
        </div>
    }
}
