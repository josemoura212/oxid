//! Choosing the address of a new link: the service's own domain with a generated
//! code, or one of the account's domains with a name.

use leptos::prelude::*;
use oxid_shared::{MAX_ALIAS_LEN, is_valid_alias};

use super::{Account, domains::ErrorLine};
use crate::{
    i18n::Locale,
    icon::{Glyph, Icon},
};

/// Where a new link will live.
#[derive(Debug, Clone, Default)]
pub struct Address {
    /// One of the account's verified domains. `None` is the service's own, where
    /// the code is generated and `alias` is ignored.
    pub domain: Option<String>,
    pub alias: String,
}

/// The host this page was served from.
pub(super) fn site_host() -> String {
    web_sys::window()
        .and_then(|window| window.location().host().ok())
        .unwrap_or_default()
}

/// Whether the rule for names has to be spelled out. Nothing typed is not wrong
/// yet.
fn name_is_wrong(address: &Address) -> bool {
    address.domain.is_some() && !address.alias.is_empty() && !is_valid_alias(address.alias.trim())
}

#[component]
pub fn AddressPicker(
    account: Account,
    address: RwSignal<Address>,
    locale: Signal<Locale>,
) -> impl IntoView {
    let hosts = Memo::new(move |_| {
        account.domains.with(|list| {
            list.iter()
                .filter(|domain| domain.verified_at.is_some())
                .map(|domain| domain.host.clone())
                .collect::<Vec<_>>()
        })
    });

    // A domain that left the account must not stay chosen behind a field that no
    // longer offers it.
    Effect::new(move |_| {
        let gone = address.with(|address| {
            address
                .domain
                .as_ref()
                .is_some_and(|chosen| hosts.with(|hosts| !hosts.contains(chosen)))
        });
        if gone {
            address.update(|address| address.domain = None);
        }
    });

    view! {
        <Show when=move || hosts.with(|hosts| !hosts.is_empty())>
            <AddressField hosts=hosts address=address locale=locale />
        </Show>
    }
}

#[component]
fn AddressField(
    hosts: Memo<Vec<String>>,
    address: RwSignal<Address>,
    locale: Signal<Locale>,
) -> impl IntoView {
    let named = move || address.with(|address| address.domain.is_some());
    let wrong = move || address.with(name_is_wrong);

    view! {
        <fieldset class="field-group">
            <legend class="field__label">{move || locale.get().strings().address_legend}</legend>
            <div class=move || {
                if named() { "address-row" } else { "address-row address-row--auto" }
            }>
                <DomainSelect hosts=hosts address=address locale=locale />
                <Show when=named>
                    <NameInput address=address locale=locale wrong=Signal::derive(wrong) />
                </Show>
            </div>
            <Show when=wrong>
                <ErrorLine
                    id="slug-error"
                    message=Signal::derive(move || {
                        locale.get().strings().address_name_rule.to_owned()
                    })
                />
            </Show>
        </fieldset>
    }
}

#[component]
fn DomainSelect(
    hosts: Memo<Vec<String>>,
    address: RwSignal<Address>,
    locale: Signal<Locale>,
) -> impl IntoView {
    view! {
        <div class="select-wrap">
            <label class="sr-only" for="domain-select">
                {move || locale.get().strings().address_domain_label}
            </label>
            <select
                id="domain-select"
                class="select"
                name="domain"
                on:change:target=move |ev| {
                    let chosen = Some(ev.target().value()).filter(|host| !host.is_empty());
                    address.update(|address| address.domain = chosen);
                }
            >
                <option
                    value=""
                    prop:selected=move || address.with(|address| address.domain.is_none())
                >
                    {site_host()}
                </option>
                {move || {
                    hosts
                        .get()
                        .into_iter()
                        .map(|host| host_option(host, address))
                        .collect_view()
                }}
            </select>
            <Icon glyph=Glyph::Down class="icon select-wrap__icon" />
        </div>
    }
}

fn host_option(host: String, address: RwSignal<Address>) -> impl IntoView {
    let own = host.clone();

    view! {
        <option
            value=host
            prop:selected=move || address.with(|address| address.domain.as_ref() == Some(&own))
        >
            {host.clone()}
        </option>
    }
}

#[component]
fn NameInput(
    address: RwSignal<Address>,
    locale: Signal<Locale>,
    wrong: Signal<bool>,
) -> impl IntoView {
    view! {
        <span class="address-row__slash" aria-hidden="true">
            "/"
        </span>
        <label class="sr-only" for="slug-input">
            {move || locale.get().strings().address_name_label}
        </label>
        <input
            id="slug-input"
            class="input input--mono"
            name="slug"
            type="text"
            required
            maxlength=MAX_ALIAS_LEN.to_string()
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            placeholder=move || locale.get().strings().address_name_label
            prop:value=move || address.with(|address| address.alias.clone())
            on:input:target=move |ev| {
                let typed = ev.target().value();
                address.update(|address| address.alias = typed);
            }
            aria-invalid=move || if wrong.get() { "true" } else { "false" }
            aria-describedby=move || wrong.get().then_some("slug-error")
        />
    }
}

#[cfg(test)]
mod tests {
    use super::{Address, name_is_wrong};

    fn on_a_domain(alias: &str) -> Address {
        Address {
            domain: Some("go.example.com".to_owned()),
            alias: alias.to_owned(),
        }
    }

    #[test]
    fn only_a_typed_name_can_be_wrong() {
        assert!(!name_is_wrong(&on_a_domain("")));
        assert!(!name_is_wrong(&on_a_domain("natal-2026 ")));
        assert!(name_is_wrong(&on_a_domain("Natal")));
        assert!(name_is_wrong(&on_a_domain("natal-")));
        assert!(!name_is_wrong(&Address {
            domain: None,
            alias: "Natal".to_owned(),
        }));
    }
}
