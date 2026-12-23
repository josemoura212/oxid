//! The modal the sign-in and e-mail screens are shown in.

use leptos::{html, prelude::*};

use crate::icon::{Glyph, Icon};

/// Only the element itself is the backdrop: everything visible is inside it.
fn on_backdrop(ev: &web_sys::MouseEvent) -> bool {
    ev.target() == ev.current_target()
}

/// The native `<dialog>` opened as a modal, which brings the focus trap, Esc and
/// the inert page behind it.
#[component]
pub fn Panel(
    /// Also the dialog's accessible name.
    #[prop(into)]
    title: Signal<String>,
    #[prop(into)] close_label: Signal<String>,
    /// Runs once the element has closed, whatever closed it.
    close: Callback<()>,
    /// For a caller that closes the dialog from code. Closing the element,
    /// rather than unmounting it, is what gives the focus back to the opener.
    #[prop(optional)]
    frame: NodeRef<html::Dialog>,
    children: Children,
) -> impl IntoView {
    // A text selection dragged out of a field ends with a click on the backdrop.
    let pressed_outside = StoredValue::new(false);
    let shut = move || {
        if let Some(dialog) = frame.get_untracked() {
            dialog.close();
        }
    };

    Effect::new(move |_| {
        if let Some(dialog) = frame.get()
            && !dialog.open()
            && let Err(error) = dialog.show_modal()
        {
            leptos::logging::warn!("could not open the dialog: {error:?}");
        }
    });

    view! {
        <dialog
            class="dialog"
            aria-labelledby="dialog-title"
            node_ref=frame
            on:close=move |_| close.run(())
            on:mousedown=move |ev| pressed_outside.set_value(on_backdrop(&ev))
            on:click=move |ev| {
                if pressed_outside.get_value() && on_backdrop(&ev) {
                    shut();
                }
            }
        >
            <div class="dialog__box">
                <div class="dialog__head">
                    <h2 id="dialog-title" class="dialog__title">
                        {move || title.get()}
                    </h2>
                    <button
                        class="btn-icon"
                        type="button"
                        aria-label=move || close_label.get()
                        on:click=move |_| shut()
                    >
                        <Icon glyph=Glyph::Close />
                    </button>
                </div>
                {children()}
            </div>
        </dialog>
    }
}

/// The text of a screen with nothing to fill in. It takes the focus, because the
/// control that had it went away with the previous screen.
#[component]
pub fn Message(#[prop(into)] text: Signal<String>) -> impl IntoView {
    let line = NodeRef::<html::P>::new();
    line.on_load(|line| {
        let _outcome = line.focus();
    });

    view! {
        <p class="dialog__text" tabindex="-1" node_ref=line>
            {move || text.get()}
        </p>
    }
}
