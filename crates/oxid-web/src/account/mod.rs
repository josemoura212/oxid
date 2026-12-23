//! Sign in, sign up, and the links that belong to an account.

pub mod address;
mod chart;
pub mod dialog;
pub mod domains;
pub mod editor;
pub mod links;
pub mod menu;
pub mod overview;
pub mod panel;
pub mod shelf;
pub mod stats;
pub mod tokens;

use leptos::prelude::*;
use oxid_shared::{AccountResponse, DomainSummary, MAX_IMPORT, OwnedLink};

pub use self::{
    address::{Address, AddressPicker},
    dialog::AccountDialog,
    menu::AccountButton,
    panel::Panel,
    shelf::{AccountShelf, Shelf},
};
use crate::{
    api::{self, Failure},
    storage::{self, SavedLink},
};

/// Everything the page needs to know about who is signed in.
#[derive(Debug, Clone, Copy)]
pub struct Account {
    /// `None` while the first check is in flight, `Some(None)` once it comes
    /// back anonymous. Three states, not two — rendering "sign in" before the
    /// answer arrives makes the button flicker for someone who is logged in.
    pub user: RwSignal<Option<Option<i64>>>,
    /// The address on the account, once it is known. Labels the menu.
    pub email: RwSignal<Option<String>>,
    pub links: RwSignal<Vec<OwnedLink>>,
    pub cursor: RwSignal<Option<String>>,
    /// The first page has been asked for and answered. Until then an empty list
    /// means nothing.
    pub ready: RwSignal<bool>,
    /// Why the links could not be read, until a later attempt works.
    pub failure: RwSignal<Option<Failure>>,
    /// The connected domains, verified or not.
    pub domains: RwSignal<Vec<DomainSummary>>,
    /// Whether the service lets this account connect domains.
    pub domains_open: RwSignal<bool>,
    /// Which screen fills the right-hand side.
    pub shelf: RwSignal<Shelf>,
    /// The link just retargeted, for its reopened screen to announce.
    pub retargeted: RwSignal<Option<String>>,
    /// Set right after a signup that imported saved links, so the note appears
    /// once instead of on every visit.
    pub imported: RwSignal<bool>,
    /// The session ended without the person asking, and the page says so.
    pub expired: RwSignal<bool>,
    /// Tells the form to drop this account's answer. Not notified when a session
    /// merely ends: the form may hold the only copy of a link.
    pub left: Trigger,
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
            email: RwSignal::new(None),
            links: RwSignal::new(Vec::new()),
            cursor: RwSignal::new(None),
            ready: RwSignal::new(false),
            failure: RwSignal::new(None),
            domains: RwSignal::new(Vec::new()),
            domains_open: RwSignal::new(false),
            shelf: RwSignal::new(Shelf::default()),
            retargeted: RwSignal::new(None),
            imported: RwSignal::new(false),
            expired: RwSignal::new(false),
            left: Trigger::new(),
        }
    }

    pub fn signed_in(self) -> bool {
        matches!(self.user.get(), Some(Some(_)))
    }

    /// Turns the page over to the account that just signed in.
    pub fn enter(self, response: AccountResponse) {
        // The form can open over a session, from a link in an e-mail.
        if self.user.get_untracked().flatten().is_some() {
            self.left.notify();
        }
        to_anonymous(self);
        self.user.set(Some(Some(response.id)));
        self.email.set(Some(response.email));
        self.domains_open.set(response.domains);
    }

    /// The person signed out.
    pub fn leave(self) {
        self.left.notify();
        to_anonymous(self);
    }

    /// `None` when the answer is for nobody: signed out, account changed or session over.
    pub async fn ask<T>(
        self,
        call: impl Future<Output = Result<T, Failure>>,
    ) -> Option<Result<T, Failure>> {
        let user = self.user.get_untracked();
        user.flatten()?;
        let answer = call.await;
        if self.user.get_untracked() != user {
            return None;
        }
        if answer.as_ref().is_err_and(Failure::is_signed_out) {
            to_anonymous(self);
            self.expired.set(true);
            return None;
        }

        Some(answer)
    }

    /// Everything the signed-in page shows.
    pub async fn load(self) {
        self.reload().await;
        self.reload_domains().await;

        match self.ask(api::me()).await {
            Some(Ok(me)) => {
                self.email.set(Some(me.email));
                self.domains_open.set(me.domains);
            }
            Some(Err(error)) => leptos::logging::warn!("could not read the account: {error}"),
            None => {}
        }
    }

    pub async fn reload_domains(self) {
        match self.ask(api::domains()).await {
            Some(Ok(domains)) => self.domains.set(domains),
            Some(Err(error)) => leptos::logging::warn!("could not load domains: {error}"),
            None => {}
        }
    }

    /// Replaces the list from the first page.
    pub async fn reload(self) {
        let Some(answer) = self.ask(api::owned_links(None)).await else {
            return;
        };

        match answer {
            Ok(page) => {
                self.links.set(page.links);
                self.cursor.set(page.next_cursor);
                self.failure.set(None);
            }
            Err(error) => {
                leptos::logging::warn!("could not load account links: {error}");
                self.failure.set(Some(error));
            }
        }
        self.ready.set(true);
    }

    pub async fn load_more(self) {
        let Some(cursor) = self.cursor.get_untracked() else {
            return;
        };

        let Some(answer) = self.ask(api::owned_links(Some(&cursor))).await else {
            return;
        };
        // The list was replaced while this page was on its way, or another call
        // already added it.
        if self.cursor.get_untracked().as_ref() != Some(&cursor) {
            return;
        }

        match answer {
            Ok(page) => {
                self.links.update(|list| list.extend(page.links));
                self.cursor.set(page.next_cursor);
                self.failure.set(None);
            }
            Err(error) => {
                leptos::logging::warn!("could not load more links: {error}");
                self.failure.set(Some(error));
            }
        }
    }
}

/// A failure is only logged: it must not block a working session, and what was not
/// sent stays in the browser.
async fn import_saved(account: Account, links: RwSignal<Vec<SavedLink>>) {
    // Another tab may have saved links this one never read, and a write that failed
    // left the only copy in memory.
    links.update(|saved| {
        for link in storage::load() {
            if saved.iter().all(|known| known.code != link.code) {
                saved.push(link);
            }
        }
    });

    loop {
        let batch: Vec<SavedLink> =
            links.with_untracked(|saved| saved.iter().take(MAX_IMPORT).cloned().collect());
        if batch.is_empty() {
            break;
        }
        let urls = batch.iter().map(|link| link.long_url.clone()).collect();

        match api::import(urls).await {
            Ok(result) => {
                if result.imported > 0 {
                    account.imported.set(true);
                }
                if result.rejected > 0 {
                    leptos::logging::warn!("{} saved links were rejected", result.rejected);
                }

                // Nothing else empties this list. Left in place, every sign-in
                // would send it again and show the import note again.
                links.update(|saved| saved.retain(|link| !batch.contains(link)));
                if let Err(error) = links.with_untracked(|saved| storage::save(saved)) {
                    leptos::logging::warn!("could not clear the saved links: {error}");
                }
            }
            Err(error) => {
                leptos::logging::warn!("could not import saved links: {error}");
                break;
            }
        }
    }

    // After the loop rather than inside it: signing in from a browser with
    // nothing saved still has to load the account.
    account.load().await;
}

/// Drops this browser to the anonymous state after any sign-out — the cookie it
/// held is gone (revoked, or on its way out), so nothing is left to keep.
fn to_anonymous(account: Account) {
    account.user.set(Some(None));
    account.email.set(None);
    account.links.set(Vec::new());
    account.cursor.set(None);
    account.ready.set(false);
    account.failure.set(None);
    account.domains.set(Vec::new());
    account.domains_open.set(false);
    account.shelf.set(Shelf::default());
    account.retargeted.set(None);
    account.imported.set(false);
    account.expired.set(false);
}
