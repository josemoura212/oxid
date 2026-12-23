//! Sign in, sign up, and the links that belong to an account.

mod chart;
mod dialog;
mod links;
mod menu;
mod overview;
mod panel;
mod stats;
mod tokens;

use leptos::prelude::*;
use oxid_shared::OwnedLink;

pub use self::{dialog::AccountDialog, links::AccountVault, menu::AccountButton, panel::Panel};
use crate::{
    api,
    storage::{self, SavedLink},
};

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

/// Drops this browser to the anonymous state after any sign-out — the cookie it
/// held is gone (revoked, or on its way out), so nothing is left to keep.
fn to_anonymous(account: Account) {
    account.user.set(Some(None));
    account.links.set(Vec::new());
    account.cursor.set(None);
    account.imported.set(false);
}
