//! The dialog shell every form and confirmation is shown in.

use leptos::prelude::*;

/// The frame every dialog sits in: the click-away veil, the panel, and a head
/// that is built here rather than supplied.
///
/// Extracted because the two screens had it verbatim, and a modal's semantics are
/// exactly the kind of thing that drifts when copied — one dialog keeping its
/// `aria-modal` while the other loses it is invisible until someone uses a screen
/// reader. `close` is a callback rather than a signal because closing means
/// different things to the callers: one clears which link is open, the other flips
/// a boolean.
#[component]
#[expect(
    clippy::needless_pass_by_value,
    reason = "`ChildrenFn` is a boxed closure the `component` macro requires by \
              value; it is called through `Show`, so the lint reads the indirection \
              as never consuming it. Only surfaced once this became `pub` for the \
              e-mail screens."
)]
pub fn Panel(
    /// What kind of thing this is — "Conta", "Dados do link".
    #[prop(into)]
    eyebrow: Signal<String>,
    /// Which one it is. Also the dialog's accessible name.
    #[prop(into)]
    title: Signal<String>,
    /// Optional third line, for a subject the title cannot carry on its own.
    #[prop(into, optional)]
    sub: Option<Signal<String>>,
    #[prop(into)] close_label: Signal<String>,
    /// Widens the panel for the screens that hold a chart.
    #[prop(optional)]
    wide: bool,
    close: Callback<()>,
    children: ChildrenFn,
) -> impl IntoView {
    view! {
        <div
            class="veil"
            role="presentation"
            on:click=move |_| close.run(())
        ></div>

        <div
            class="panel"
            class:panel--wide=wide
            role="dialog"
            aria-modal="true"
            aria-label=move || title.get()
        >
            // The head is built here rather than passed in, which is what makes
            // this a pattern instead of a wrapper: every dialog gets the same
            // eyebrow, title and close affordance in the same place, and none of
            // them can quietly grow a different one.
            <div class="panel-head">
                <div class="panel-heading">
                    <span class="panel-eyebrow">{move || eyebrow.get()}</span>
                    <h2 class="panel-title">{move || title.get()}</h2>
                    {sub.map(|sub| view! { <span class="panel-sub">{move || sub.get()}</span> })}
                </div>

                <button
                    class="panel-close"
                    type="button"
                    aria-label=move || close_label.get()
                    on:click=move |_| close.run(())
                >
                    "×"
                </button>
            </div>

            {children()}
        </div>
    }
}
