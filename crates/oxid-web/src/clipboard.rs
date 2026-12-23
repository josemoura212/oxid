//! Copying, and saying whether it worked.

use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::{
    i18n::Locale,
    icon::{Glyph, Icon},
};

/// How long the button keeps saying what happened.
const FEEDBACK: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Copied {
    Idle,
    Done,
    Failed,
}

/// `false` when the browser refused: a denied permission or a page that is not on
/// a secure origin.
async fn copy(text: &str) -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };

    JsFuture::from(window.navigator().clipboard().write_text(text))
        .await
        .is_ok()
}

/// Copies `text` and answers on the button itself.
#[component]
pub fn CopyButton(
    #[prop(into)] text: Signal<String>,
    locale: Signal<Locale>,
    #[prop(default = "btn btn--quiet")] class: &'static str,
    /// Shows the icon before the label.
    #[prop(optional)]
    icon: bool,
) -> impl IntoView {
    let state = RwSignal::new(Copied::Idle);
    let copy_now = Action::new_local(move |(): &()| {
        let text = text.get_untracked();
        async move {
            state.set(if copy(&text).await {
                Copied::Done
            } else {
                Copied::Failed
            });
            // `try_set`: the button may be gone by then.
            set_timeout(
                move || {
                    let _gone = state.try_set(Copied::Idle);
                },
                FEEDBACK,
            );
        }
    });

    view! {
        <button
            class=class
            type="button"
            on:click=move |_| {
                copy_now.dispatch(());
            }
        >
            {icon.then(|| view! { <Icon glyph=Glyph::Copy /> })}
            <span aria-live="polite">
                {move || {
                    let strings = locale.get().strings();
                    match state.get() {
                        Copied::Idle => strings.copy,
                        Copied::Done => strings.copied,
                        Copied::Failed => strings.copy_failed,
                    }
                }}
            </span>
        </button>
    }
}
