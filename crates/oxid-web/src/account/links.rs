//! The links that belong to the account.

use leptos::prelude::*;
use oxid_shared::OwnedLink;

use super::{Account, overview::OverviewChart, stats::LinkStats};
use crate::i18n::Locale;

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
