//! The links kept in this browser, shown while nobody is signed in.

use leptos::{prelude::*, wasm_bindgen::JsCast};

use crate::{
    clipboard::CopyButton,
    i18n::Locale,
    icon::{Glyph, Icon},
    storage::{self, SavedLink},
};

const TITLE_ID: &str = "shelf-title";

#[component]
pub fn BrowserVault(
    links: RwSignal<Vec<SavedLink>>,
    storage_failed: RwSignal<bool>,
    locale: Signal<Locale>,
) -> impl IntoView {
    let remove = Callback::new(move |code: String| {
        // Before the row goes: the button that has the focus goes with it.
        let next = links.with_untracked(|list| heir(list, &code).map(remove_id));
        focus_on(next.as_deref().unwrap_or(TITLE_ID));
        change(links, storage_failed, |list| {
            list.retain(|saved| saved.code != code);
        });
    });

    let tally = move || {
        links.with(|list| {
            (!list.is_empty()).then(|| {
                let saved: usize = list.iter().map(SavedLink::saved_chars).sum();
                locale.get().tally(list.len(), saved)
            })
        })
    };

    view! {
        <div class="shelf-head">
            <h2 id=TITLE_ID class="shelf-title" tabindex="-1">
                {move || locale.get().strings().vault_title}
            </h2>
            {move || tally().map(|tally| view! { <p class="shelf-meta">{tally}</p> })}
        </div>

        <Show
            when=move || !links.with(Vec::is_empty)
            fallback=move || {
                view! { <p class="shelf-empty">{move || locale.get().strings().vault_empty}</p> }
            }
        >
            <ul class="entry-list">
                <For each=move || links.get() key=|link| link.code.clone() let:link>
                    <Entry link=link remove=remove locale=locale />
                </For>
            </ul>
        </Show>

        <div class="shelf-footer">
            {move || {
                storage_failed
                    .get()
                    .then(|| {
                        view! {
                            <p class="form-error" role="alert">
                                <Icon glyph=Glyph::Alert />
                                <span>{move || locale.get().strings().storage_error}</span>
                            </p>
                        }
                    })
            }}
            <p class="privacy-note">{move || locale.get().strings().vault_note}</p>
        </div>
    }
}

#[component]
fn Entry(link: SavedLink, remove: Callback<String>, locale: Signal<Locale>) -> impl IntoView {
    let SavedLink {
        code,
        short_url,
        long_url,
    } = link;
    let id = remove_id(&code);
    let label = {
        let code = code.clone();
        move || locale.get().remove_label(&code)
    };

    view! {
        <li class="entry">
            <div class="entry__main">
                <a class="entry__short" href=short_url.clone() target="_blank" rel="noreferrer">
                    <span class="entry__code">{code.clone()}</span>
                </a>
                <p class="entry__dest" title=long_url>
                    {long_url.clone()}
                </p>
            </div>
            <div class="entry__actions">
                <CopyButton text=Signal::stored(short_url) locale=locale />
                <button
                    id=id
                    class="btn-icon btn-icon--danger"
                    type="button"
                    aria-label=label
                    on:click=move |_| remove.run(code.clone())
                >
                    <Icon glyph=Glyph::Remove />
                </button>
            </div>
        </li>
    }
}

fn remove_id(code: &str) -> String {
    format!("remove-{code}")
}

fn heir<'a>(list: &'a [SavedLink], removed: &str) -> Option<&'a str> {
    let at = list.iter().position(|saved| saved.code == removed)?;

    list.get(at.saturating_add(1))
        .or_else(|| at.checked_sub(1).and_then(|before| list.get(before)))
        .map(|saved| saved.code.as_str())
}

pub fn focus_on(id: &str) {
    if let Some(element) = document().get_element_by_id(id)
        && let Ok(element) = element.dyn_into::<web_sys::HtmlElement>()
    {
        let _outcome = element.focus();
    }
}

/// Edits what storage holds, not what is on screen: another tab may have written
/// since this one read. After a failed write the screen has the only copy.
pub fn change(
    links: RwSignal<Vec<SavedLink>>,
    storage_failed: RwSignal<bool>,
    edit: impl FnOnce(&mut Vec<SavedLink>),
) {
    let only_copy = storage_failed.get_untracked();
    links.update(|list| {
        if !only_copy {
            *list = storage::load();
        }
        edit(list);
    });

    // `with_untracked` rather than `read_untracked`: the borrow ends with the closure.
    match links.with_untracked(|list| storage::save(list)) {
        Ok(()) => storage_failed.set(false),
        Err(error) => {
            // Private browsing and a full quota both reject writes. The link
            // still exists on the server — what is lost is only this browser's
            // memory of it, which is what the person is told. The reason itself
            // goes to the console: it is for whoever is debugging, not for them.
            leptos::logging::warn!("could not save the link list: {error}");
            storage_failed.set(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::heir;
    use crate::storage::SavedLink;

    fn link(code: &str) -> SavedLink {
        SavedLink {
            code: code.to_owned(),
            short_url: String::new(),
            long_url: String::new(),
        }
    }

    #[test]
    fn the_focus_goes_to_the_next_row_then_to_the_previous() {
        let list = [link("a"), link("b"), link("c")];

        assert_eq!(heir(&list, "a"), Some("b"));
        assert_eq!(heir(&list, "c"), Some("b"));
        assert_eq!(heir(&[link("a")], "a"), None);
        assert_eq!(heir(&list, "z"), None);
    }
}
