//! API tokens: creating, listing and revoking them.

use leptos::prelude::*;
use oxid_shared::{ApiTokenSummary, MAX_TOKEN_NAME_LEN};

use super::{chart::day_label, panel::Panel};
use crate::{api, app::copy_to_clipboard, i18n::Locale};

/// Minting, listing and revoking the account's API tokens.
///
/// The secret lives in a signal here and nowhere else — not in the list, not in
/// storage. Closing the dialog drops it, which mirrors the server: it kept a
/// digest and cannot produce the token again either. That is why the warning
/// beside it is a sentence and not a hint.
#[component]
pub(super) fn TokensDialog(open: RwSignal<bool>, locale: Signal<Locale>) -> impl IntoView {
    let tokens = RwSignal::new(Vec::<ApiTokenSummary>::new());
    let failed = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    // The freshly minted secret, shown once. Cleared when the dialog closes.
    let secret = RwSignal::new(None::<String>);
    let copied = RwSignal::new(false);

    let reload = Action::new_local(move |(): &()| async move {
        match api::list_tokens().await {
            Ok(list) => {
                tokens.set(list);
                failed.set(false);
            }
            Err(error) => {
                leptos::logging::warn!("could not load tokens: {error}");
                failed.set(true);
            }
        }
    });

    let create = Action::new_local(move |(): &()| {
        let wanted = name.get().trim().to_owned();
        async move {
            if wanted.is_empty() {
                return;
            }

            match api::create_token(wanted).await {
                Ok(created) => {
                    secret.set(Some(created.secret));
                    copied.set(false);
                    name.set(String::new());
                    reload.dispatch(());
                }
                Err(error) => leptos::logging::warn!("could not create token: {error}"),
            }
        }
    });

    let revoke = Action::new_local(move |id: &i64| {
        let id = *id;
        async move {
            match api::revoke_token(id).await {
                Ok(()) => {
                    reload.dispatch(());
                }
                Err(error) => leptos::logging::warn!("could not revoke token: {error}"),
            }
        }
    });

    Effect::new(move |_| {
        if open.get() {
            reload.dispatch(());
        }
    });

    let pending = create.pending();

    view! {
        <Show when=move || open.get()>
            <Panel
                eyebrow=Signal::derive(move || locale.get().strings().account_dialog.to_owned())
                title=Signal::derive(move || locale.get().strings().tokens_title.to_owned())
                close_label=Signal::derive(move || locale.get().strings().close.to_owned())
                close=Callback::new(move |()| {
                    // Dropping the secret on close is the point, not tidiness:
                    // leaving it on screen would make it look recoverable.
                    secret.set(None);
                    open.set(false);
                })
            >

                {move || {
                    secret
                        .get()
                        .map(|value| {
                            let strings = locale.get().strings();
                            // Two owners: the macro moves what it renders, so the
                            // element and the click handler each need their own.
                            let shown = value.clone();
                            view! {
                                <div class="secret" role="alert">
                                    <div class="secret-row">
                                        <code class="secret-value">{shown}</code>
                                        <button
                                            class="btn btn--quiet secret-copy"
                                            type="button"
                                            on:click=move |_| {
                                                copy_to_clipboard(&value);
                                                copied.set(true);
                                            }
                                        >
                                            {move || {
                                                let strings = locale.get().strings();
                                                if copied.get() { strings.copied } else { strings.copy }
                                            }}
                                        </button>
                                    </div>
                                    <p class="secret-warning">{strings.tokens_secret_warning}</p>
                                </div>
                            }
                        })
                }}

                <form
                    class="panel-foot"
                    on:submit=move |ev| {
                        ev.prevent_default();
                        create.dispatch(());
                    }
                >
                    <label class="field" for="token-name">
                        <span class="field-label">
                            {move || locale.get().strings().tokens_name_label}
                        </span>
                        <input
                            id="token-name"
                            class="field-input"
                            type="text"
                            required
                            maxlength=MAX_TOKEN_NAME_LEN.to_string()
                            placeholder=move || locale.get().strings().tokens_name_placeholder
                            prop:value=move || name.get()
                            on:input:target=move |ev| name.set(ev.target().value())
                        />
                    </label>

                    <button
                        class="btn"
                        type="submit"
                        disabled=move || pending.get() || name.get().trim().is_empty()
                    >
                        {move || {
                            let strings = locale.get().strings();
                            if pending.get() { strings.tokens_creating } else { strings.tokens_create }
                        }}
                    </button>
                </form>

                <div class="panel-body">
                    {move || {
                        let strings = locale.get().strings();

                        if failed.get() {
                            return view! { <p class="status">{strings.tokens_error}</p> }
                                .into_any();
                        }

                        let list = tokens.get();
                        if list.is_empty() {
                            return view! { <p class="status">{strings.tokens_empty}</p> }
                                .into_any();
                        }

                        let rows: Vec<_> = list
                            .into_iter()
                            .map(|token| {
                                let id = token.id;
                                let used = token
                                    .last_used_at
                                    .as_deref()
                                    .map_or_else(
                                        || strings.tokens_never_used.to_owned(),
                                        |at| format!("{} {}", strings.tokens_used_prefix, day_label(at)),
                                    );
                                let created = format!(
                                    "{} {}",
                                    strings.tokens_created_prefix,
                                    day_label(&token.created_at),
                                );

                                view! {
                                    <li class="row">
                                        <span class="row-name">{token.name}</span>
                                        <span class="row-meta">{created}" · "{used}</span>
                                        <button
                                            class="btn--quiet"
                                            type="button"
                                            on:click=move |_| {
                                                revoke.dispatch(id);
                                            }
                                        >
                                            {strings.tokens_revoke}
                                        </button>
                                    </li>
                                }
                            })
                            .collect();

                        view! { <ul class="rows">{rows}</ul> }.into_any()
                    }}
                </div>
            </Panel>
        </Show>
    }
}
