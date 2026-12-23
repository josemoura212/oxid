//! The links that belong to the account.

use leptos::prelude::*;
use oxid_shared::OwnedLink;

use super::{
    Account, Shelf,
    domains::{Announcement, Announcer},
    stats::Problem,
};
use crate::{
    clipboard::CopyButton,
    i18n::Locale,
    icon::{Glyph, Icon},
    url::{split_short, strip_scheme},
};

/// The account's links, replacing the browser list once signed in.
#[component]
pub(super) fn AccountVault(account: Account, locale: Signal<Locale>) -> impl IntoView {
    view! {
        <div class="shelf-head">
            <div class="shelf-head__row">
                <h2 id="shelf-title" class="shelf-title">
                    {move || locale.get().strings().vault_account_title}
                </h2>
                <Show when=move || !account.links.read().is_empty()>
                    <button
                        class="btn btn--secondary"
                        type="button"
                        on:click=move |_| account.shelf.set(Shelf::Overview)
                    >
                        <Icon glyph=Glyph::Chart />
                        <span>{move || locale.get().strings().overview_open}</span>
                    </button>
                </Show>
            </div>
        </div>

        <Show when=move || account.imported.get()>
            <p class="notice" role="status">
                {move || locale.get().strings().import_note}
            </p>
        </Show>

        <Listing account=account locale=locale />
    }
}

#[component]
fn Listing(account: Account, locale: Signal<Locale>) -> impl IntoView {
    // Both buttons go away once they have nothing left to do, and the focus with
    // them.
    let announcer = Announcer::new();
    let settled = move || {
        if account.failure.with_untracked(Option::is_none) {
            announcer.say(String::new(), |strings| strings.loaded);
        }
    };
    let retry = Action::new_local(move |(): &()| async move {
        account.reload().await;
        settled();
    });
    let more = Action::new_local(move |(): &()| async move {
        account.load_more().await;
        if account.cursor.with_untracked(Option::is_none) {
            settled();
        }
    });
    let retrying = retry.pending();
    let loading_more = more.pending();
    let empty = move || {
        account.ready.get() && account.failure.read().is_none() && account.links.read().is_empty()
    };

    view! {
        <Announcement announcer=announcer locale=locale />
        <Show when=move || !account.ready.get()>
            <p class="shelf-empty" role="status">
                {move || locale.get().strings().stats_loading}
            </p>
        </Show>
        <Show when=empty>
            <p class="shelf-empty">{move || locale.get().strings().vault_account_empty}</p>
        </Show>

        <ul class="entry-list">
            // Keyed by both URLs: a code can repeat across domains, and a named
            // link can be pointed somewhere else.
            <For
                each=move || account.links.get()
                key=|link| (link.short_url.clone(), link.long_url.clone())
                let:link
            >
                <Entry link=link account=account locale=locale />
            </For>
        </ul>

        {move || {
            account
                .failure
                .get()
                .map(|failure| {
                    view! {
                        <Problem
                            message=locale.get().failure(&failure)
                            locale=locale
                            busy=retrying
                            retry=Callback::new(move |()| {
                                retry.dispatch(());
                            })
                        />
                    }
                })
        }}

        <Show when=move || account.cursor.get().is_some()>
            <div class="shelf-footer">
                <button
                    class="btn btn--secondary"
                    type="button"
                    // Not `disabled`, which would drop the focus of whoever pressed it.
                    aria-disabled=move || loading_more.get().then_some("true")
                    on:click=move |_| {
                        if !loading_more.get_untracked() {
                            more.dispatch(());
                        }
                    }
                >
                    {move || {
                        let strings = locale.get().strings();
                        if loading_more.get() { strings.stats_loading } else { strings.load_more }
                    }}
                </button>
            </div>
        </Show>
    }
}

#[component]
fn Entry(link: OwnedLink, account: Account, locale: Signal<Locale>) -> impl IntoView {
    let shown = strip_scheme(&link.short_url).to_owned();
    let copy_of = shown.clone();
    let (host, code) = split_short(&link.short_url);
    let (host, code) = (host.to_owned(), code.to_owned());

    view! {
        <li class="entry">
            <div class="entry__main">
                <a
                    class="entry__short"
                    href=link.short_url.clone()
                    target="_blank"
                    rel="noreferrer"
                >
                    <span class="entry__host">{host}</span>
                    <span class="entry__code">{code}</span>
                </a>
                <p class="entry__dest" title=link.long_url.clone()>
                    {link.long_url.clone()}
                </p>
            </div>
            <div class="entry__actions">
                <CopyButton
                    text=link.short_url.clone()
                    locale=locale
                    attr:aria-label=move || {
                        format!("{} {copy_of}", locale.get().strings().copy)
                    }
                />
                <button
                    class="btn btn--quiet"
                    type="button"
                    aria-label=move || format!("{}: {shown}", locale.get().strings().stats_open)
                    on:click=move |_| account.shelf.set(Shelf::Stats(link.clone()))
                >
                    {move || locale.get().strings().stats_open}
                </button>
            </div>
        </li>
    }
}
