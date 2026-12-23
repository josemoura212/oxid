//! Two locales, one catalogue, no dependency. `leptos_i18n` pays off once real
//! plural rules or date formatting show up.

use leptos::logging;

use crate::{api::Failure, storage};

/// Separate from the saved-links key, and versioned for the same reason.
const KEY: &str = "oxid.locale.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    En,
    PtBr,
}

impl Locale {
    /// Portuguese, matching what `index.html` ships with. English is served only
    /// to someone whose browser asks for it.
    pub const DEFAULT: Self = Self::PtBr;

    /// The explicit choice wins over the browser. Someone running an English
    /// system who reads Portuguese has no other way out, and detection alone
    /// would trap them.
    pub fn resolve() -> Self {
        Self::stored().unwrap_or_else(Self::from_browser)
    }

    fn stored() -> Option<Self> {
        storage::read::<String>(KEY)
            .ok()
            .flatten()
            .and_then(|tag| Self::from_tag(&tag))
    }

    /// `language()` rather than `languages()`: the first entry is the one the
    /// person put first, and reading the full list would pull in `js_sys` to
    /// walk a JS array for a tie-break that almost never happens.
    ///
    /// Anything the catalogue does not cover lands on Portuguese, which is also
    /// what the static `index.html` declares — so the language never changes
    /// under someone between the first paint and the app mounting.
    fn from_browser() -> Self {
        let Some(window) = web_sys::window() else {
            return Self::DEFAULT;
        };

        window
            .navigator()
            .language()
            .and_then(|tag| Self::from_tag(&tag))
            .unwrap_or(Self::DEFAULT)
    }

    /// Matches on the primary subtag, so `pt`, `pt-BR` and `pt-PT` all land on
    /// Portuguese, and `en-GB` on English. Anything else is `None` and the
    /// caller falls back to [`Self::DEFAULT`].
    fn from_tag(tag: &str) -> Option<Self> {
        let primary = tag.split('-').next()?.to_lowercase();

        match primary.as_str() {
            "pt" => Some(Self::PtBr),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    pub fn remember(self) {
        if let Err(error) = storage::write(KEY, self.tag()) {
            // Not worth interrupting anyone over: the page still shows the
            // chosen language, it just will not remember it next time.
            logging::warn!("could not store the language preference: {error}");
        }
    }

    pub const fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::En => "EN",
            Self::PtBr => "PT",
        }
    }

    /// A failed call in the reader's language.
    ///
    /// What is not listed here is shown as the server wrote it.
    pub fn failure(self, failure: &Failure) -> String {
        let strings = self.strings();

        let known = match failure {
            Failure::Unreachable => strings.error_unreachable,
            Failure::TooMany => strings.error_too_many,
            Failure::Refused { kind, message } => match kind.rsplit('/').next() {
                Some("unauthorized") => strings.error_signed_out,
                Some("invalid-credentials") => strings.error_credentials,
                Some("invalid-url") => strings.error_url,
                Some("url-too-long") => strings.error_url_too_long,
                Some("invalid-token") => strings.error_link_spent,
                Some("alias-taken") => strings.error_alias_taken,
                Some("domain-taken") => strings.error_domain_taken,
                Some("domain-in-use") => strings.error_domain_in_use,
                Some("domain-crowded") => strings.error_domain_crowded,
                Some("not-found") => strings.error_missing,
                Some("invalid-input") => strings.error_input,
                Some("overloaded" | "unavailable" | "internal") => strings.error_server,
                _ => return message.clone(),
            },
        };

        known.to_owned()
    }

    pub const fn strings(self) -> &'static Strings {
        match self {
            Self::En => &EN,
            Self::PtBr => &PT_BR,
        }
    }

    pub fn tally(self, links: usize, saved: usize) -> String {
        let unit = if links == 1 {
            self.strings().link_one
        } else {
            self.strings().link_many
        };

        format!("{links} {unit} · {saved} {}", self.strings().chars_saved)
    }

    pub fn remove_label(self, code: &str) -> String {
        format!("{} {code}", self.strings().remove_prefix)
    }
}

/// Every piece of text on the page. Keeping them in one struct means a new
/// locale is a compile error until it is complete, instead of a silent fallback
/// to English at runtime.
#[derive(Debug)]
pub struct Strings {
    pub document_title: &'static str,
    pub document_description: &'static str,
    pub thesis_lead: &'static str,
    pub thesis_turn: &'static str,
    pub url_label: &'static str,
    pub url_placeholder: &'static str,
    pub shorten: &'static str,
    pub shortening: &'static str,
    pub copy: &'static str,
    pub copied: &'static str,
    pub vault_title: &'static str,
    pub vault_empty: &'static str,
    pub vault_note: &'static str,
    pub storage_error: &'static str,
    pub link_one: &'static str,
    pub link_many: &'static str,
    pub chars_saved: &'static str,
    pub remove_prefix: &'static str,
    pub language_group: &'static str,
    pub nav_label: &'static str,
    pub copy_failed: &'static str,
    pub domains_title: &'static str,

    pub error_unreachable: &'static str,
    pub error_too_many: &'static str,
    pub error_server: &'static str,
    pub error_signed_out: &'static str,
    pub error_credentials: &'static str,
    pub error_url: &'static str,
    pub error_url_too_long: &'static str,
    pub error_link_spent: &'static str,
    pub error_alias_taken: &'static str,
    pub error_domain_taken: &'static str,
    pub error_domain_in_use: &'static str,
    pub error_domain_crowded: &'static str,
    pub error_domain_gone: &'static str,
    pub error_missing: &'static str,
    pub error_input: &'static str,

    // Accounts.
    pub sign_in: &'static str,
    pub sign_out: &'static str,
    pub sign_out_all: &'static str,
    pub account_menu: &'static str,
    pub sign_up: &'static str,
    pub email_label: &'static str,
    pub password_label: &'static str,
    pub password_hint: &'static str,
    pub password_confirm_label: &'static str,
    pub password_mismatch: &'static str,
    pub have_account: &'static str,
    pub no_account: &'static str,
    pub close: &'static str,
    pub working: &'static str,
    pub vault_account_title: &'static str,
    pub vault_account_empty: &'static str,
    /// The sentence that keeps the import from looking like a bug. The codes
    /// created are new, so the list changes addresses after signing up, and
    /// saying so is cheaper than answering the question later.
    pub import_note: &'static str,
    pub load_more: &'static str,

    // Analytics.
    pub stats_open: &'static str,
    pub stats_title: &'static str,
    pub stats_total: &'static str,
    pub stats_unique: &'static str,
    pub stats_empty: &'static str,
    pub stats_loading: &'static str,
    pub overview_open: &'static str,
    pub overview_title: &'static str,

    // API tokens.
    pub tokens_menu: &'static str,
    // The e-mail flows.
    /// Shown after a signup, and worded to fit **both** outcomes it can have.
    /// The server answers the same thing for a new address and one that already
    /// has an account, so this sentence must not promise a confirmation link —
    /// only that a message is on its way.
    pub check_inbox_title: &'static str,
    pub check_inbox_body: &'static str,
    pub resend: &'static str,
    pub resend_hint: &'static str,
    pub resend_sent: &'static str,
    pub back_to_sign_in: &'static str,
    pub forgot_password: &'static str,
    pub forgot_title: &'static str,
    pub forgot_body: &'static str,
    pub forgot_send: &'static str,
    /// Deliberately conditional: "if this address has an account". Confirming
    /// that it does would reopen the enumeration the server closes.
    pub forgot_sent: &'static str,
    pub verify_title: &'static str,
    pub verify_working: &'static str,
    pub verify_done: &'static str,
    pub reset_title: &'static str,
    pub reset_checking: &'static str,
    pub reset_body: &'static str,
    pub reset_new_password: &'static str,
    pub reset_save: &'static str,
    pub reset_done: &'static str,

    pub tokens_title: &'static str,
    pub tokens_note: &'static str,
    pub tokens_empty: &'static str,
    pub tokens_name_label: &'static str,
    pub tokens_name_placeholder: &'static str,
    pub tokens_create: &'static str,
    pub tokens_creating: &'static str,
    /// Must say the secret cannot be shown again.
    pub tokens_secret_warning: &'static str,
    pub tokens_revoke: &'static str,
    pub tokens_never_used: &'static str,
    pub tokens_used_prefix: &'static str,
    pub tokens_created_prefix: &'static str,
    pub top_countries: &'static str,
    pub top_devices: &'static str,
    pub top_referrers: &'static str,
    pub direct_traffic: &'static str,
    /// Named rather than folded into the totals: the number is only meaningful
    /// if someone can see it was excluded. Two forms, because "1 bots" is the
    /// kind of detail that makes a screen look unfinished — and the moment a
    /// third language needs more than two, this catalogue stops being enough
    /// and the `leptos_i18n` trade in the module header flips.
    pub bots_excluded_one: &'static str,
    pub bots_excluded_many: &'static str,

    pub retry: &'static str,
    pub cancel: &'static str,
    pub loaded: &'static str,
    pub remove_confirm: &'static str,

    pub shorten_named_turn: &'static str,

    pub stats_days: &'static str,
    pub stats_window: &'static str,
    pub stats_stale: &'static str,
    pub stats_retargeted: &'static str,
    pub stats_retargeted_note: &'static str,
    pub stats_click_one: &'static str,
    pub stats_click_many: &'static str,
    pub stats_range_to: &'static str,
    pub stats_per_day: &'static str,
    pub stats_other_links: &'static str,
    pub stats_partial: &'static str,
    pub stats_country_unknown: &'static str,
    pub stats_device_mobile: &'static str,
    pub stats_device_desktop: &'static str,
    pub stats_device_tablet: &'static str,
    pub stats_device_bot: &'static str,
    pub stats_device_other: &'static str,
    pub stats_referrer_direct: &'static str,

    pub domains_intro: &'static str,
    pub domains_field_label: &'static str,
    pub domains_placeholder: &'static str,
    pub domains_add: &'static str,
    pub domains_adding: &'static str,
    pub domains_already_connected: &'static str,
    pub domains_invalid: &'static str,
    pub domains_limit: &'static str,
    pub domains_empty: &'static str,
    pub domains_added: &'static str,
    pub domains_removed: &'static str,
    pub domains_now_verified: &'static str,
    pub domains_status_verified: &'static str,
    pub domains_status_pending: &'static str,
    pub domains_status_opening: &'static str,
    pub domains_status_live: &'static str,
    pub domains_now_live: &'static str,
    pub domains_not_live: &'static str,
    pub domains_record_type: &'static str,
    pub domains_record_name: &'static str,
    pub domains_record_value: &'static str,
    pub domains_verify: &'static str,
    pub domains_verifying: &'static str,
    pub domains_record_missing: &'static str,
    pub domains_dns_delay: &'static str,
    pub domains_setup: &'static str,
    pub domains_setup_hint: &'static str,
    pub domains_cname_hint: &'static str,
    pub domains_cname_live: &'static str,
    pub domains_remove: &'static str,

    pub address_legend: &'static str,
    pub address_domain_label: &'static str,
    pub address_name_label: &'static str,
    pub address_name_rule: &'static str,
    pub editor_title: &'static str,
    pub editor_url_label: &'static str,
    pub editor_save: &'static str,
    pub editor_saving: &'static str,
    pub editor_hint: &'static str,
    pub editor_changed: &'static str,
    pub editor_remove: &'static str,
    pub editor_remove_warning: &'static str,

    pub tokens_limit: &'static str,
    pub tokens_revoke_confirm: &'static str,
    pub tokens_revoked: &'static str,
    pub tokens_revoke_failed: &'static str,
}

static EN: Strings = Strings {
    document_title: "Oxid",
    document_description: "High-performance URL shortener in Rust",
    thesis_lead: "Long links in. ",
    thesis_turn: "Seven characters out.",
    url_label: "Long URL",
    url_placeholder: "https://example.com/a/very/long/url",
    shorten: "Shorten",
    shortening: "Shortening",
    copy: "Copy",
    copied: "Copied",
    vault_title: "In this browser",
    vault_empty: "Nothing here yet. Shorten a link and it stays on this device.",
    vault_note: "Kept in this browser only until you sign in to an account: the links then move to it. Removing a link here does not disable it: anyone holding it keeps being redirected.",
    storage_error: "This browser refused to save the list. Copy the link before leaving.",
    link_one: "link",
    link_many: "links",
    chars_saved: "characters saved",
    remove_prefix: "Remove from this list:",
    language_group: "Language",
    nav_label: "Main",
    copy_failed: "Could not copy",
    domains_title: "Domains",

    error_unreachable: "No answer from the server. Check your connection and try again.",
    error_too_many: "Too many requests in a row. Wait a few seconds and try again.",
    error_server: "Something failed on our side. Try again in a moment.",
    error_signed_out: "Your session ended. Sign in again.",
    error_credentials: "Wrong email or password.",
    error_url: "This does not look like a web address. It has to start with http:// or https:// and have no spaces.",
    error_url_too_long: "This address is too long to shorten.",
    error_link_spent: "This link has expired or was already used. Ask for another.",
    error_alias_taken: "This name is already in use or reserved on this domain.",
    error_domain_taken: "Another account already proved this domain. Delete its old _oxid TXT record and check again.",
    error_domain_in_use: "This domain still has links. Remove them first.",
    error_domain_crowded: "This domain already has 5 addresses connected, counting every account. Remove one and check again.",
    error_domain_gone: "This domain is no longer available in your account.",
    error_missing: "This is not here anymore. Reload the page.",
    error_input: "Check what you typed and try again.",

    sign_in: "Sign in",
    sign_out: "Sign out",
    sign_out_all: "Sign out of all devices",
    account_menu: "Account menu",
    sign_up: "Create account",
    email_label: "Email",
    password_label: "Password",
    password_hint: "At least 12 characters. Length is the only rule.",
    password_confirm_label: "Confirm password",
    password_mismatch: "The two passwords do not match.",
    have_account: "Already have an account?",
    no_account: "No account yet?",
    close: "Close",
    working: "Working",
    vault_account_title: "In your account",
    vault_account_empty: "No links in this account yet.",
    import_note: "Links saved in this browser were added to your account with new codes. The old links still work.",
    load_more: "Load more",
    stats_open: "Stats",
    stats_title: "Link data",
    stats_total: "total clicks",
    stats_unique: "unique",
    stats_empty: "No clicks yet in this window.",
    stats_loading: "Loading…",
    overview_open: "Overview",
    overview_title: "All your links",

    tokens_menu: "API tokens",
    check_inbox_title: "Check your inbox",
    check_inbox_body: "Open the message we sent to this address and follow it. If nothing arrives, try signing in.",
    resend: "Send it again",
    resend_hint: "Never got the confirmation email?",
    resend_sent: "If this address still needs confirming, a link is on its way.",
    back_to_sign_in: "Back to sign in",
    forgot_password: "Forgot your password?",
    forgot_title: "Reset your password",
    forgot_body: "Type the address on your account and we will send a link to set a new password.",
    forgot_send: "Send the link",
    forgot_sent: "If that address has an account, a link is on its way. It lasts two hours.",
    verify_title: "Confirming your address",
    verify_working: "One moment.",
    verify_done: "Confirmed. You can sign in now.",
    reset_title: "Set a new password",
    reset_checking: "Checking the link.",
    reset_body: "Choose a new password. Every session you have open will end.",
    reset_new_password: "New password",
    reset_save: "Save",
    reset_done: "Done. Sign in with the new password.",
    tokens_title: "API tokens",
    tokens_note: "A token acts on your account without the password: it creates and changes links, reads their clicks and manages domains. It cannot create or revoke tokens. It works until you revoke it or change the password. Signing out of all devices does not turn it off.",
    tokens_empty: "No tokens yet.",
    tokens_name_label: "Name",
    tokens_name_placeholder: "laptop extension",
    tokens_create: "Create token",
    tokens_creating: "Creating",
    tokens_secret_warning: "Copy it now: this is the only time it is shown. The server keeps a fingerprint, not the token, and cannot show it again.",
    tokens_revoke: "Revoke",
    tokens_never_used: "never used",
    tokens_used_prefix: "last used",
    tokens_created_prefix: "created",
    top_countries: "Countries",
    top_devices: "Devices",
    top_referrers: "Referrers",
    direct_traffic: "No referrer yet.",
    bots_excluded_one: "bot, in the total but not in the lists",
    bots_excluded_many: "bots, in the total but not in the lists",

    retry: "Try again",
    cancel: "Cancel",
    loaded: "Loaded.",
    remove_confirm: "Yes, remove",

    shorten_named_turn: "Your name comes out.",

    stats_days: "days",
    stats_window: "Time window",
    stats_stale: "The numbers below are the previous ones.",
    stats_retargeted: "Destination changed on",
    stats_retargeted_note: "Clicks from before the change are counted too.",
    stats_click_one: "click",
    stats_click_many: "clicks",
    stats_range_to: "to",
    stats_per_day: "Clicks per day",
    stats_other_links: "Other links",
    stats_partial: "The chart and the daily counts show only the busiest links. The totals above include others.",
    stats_country_unknown: "Unknown",
    stats_device_mobile: "Phone",
    stats_device_desktop: "Computer",
    stats_device_tablet: "Tablet",
    stats_device_bot: "Bot",
    stats_device_other: "Other",
    stats_referrer_direct: "Direct",

    domains_intro: "Use your own domain in your account links. A TXT record proves it is yours.",
    domains_field_label: "Domain",
    domains_placeholder: "go.yourcompany.com",
    domains_add: "Add domain",
    domains_adding: "Adding",
    domains_already_connected: "This domain is already connected. See the list below.",
    domains_invalid: "This domain can't be used. Type something like go.yourcompany.com. The domain of this site does not work.",
    domains_limit: "You reached the domain limit. Remove one to add another.",
    domains_empty: "No domains yet.",
    domains_added: "added. Create the TXT record shown below.",
    domains_removed: "removed.",
    domains_now_verified: "verified. Now create the CNAME record.",
    domains_status_verified: "Verified",
    domains_status_pending: "Not verified",
    domains_status_opening: "Not live yet",
    domains_status_live: "Live",
    domains_now_live: "is live.",
    domains_not_live: "This domain doesn't open yet. Check the CNAME record. Once it is right, the certificate takes a few minutes.",
    domains_record_type: "Type",
    domains_record_name: "Name",
    domains_record_value: "Value",
    domains_verify: "Check now",
    domains_verifying: "Checking",
    domains_record_missing: "The TXT record is not there yet. DNS can take a few minutes. Try checking again.",
    domains_dns_delay: "A DNS change can take a few minutes to show up.",
    domains_setup: "Set up on Cloudflare",
    domains_setup_hint: "Cloudflare shows the records and creates them once you approve. Then come back and check. Or create them by hand:",
    domains_cname_hint: "Point the domain to this site with a CNAME record:",
    domains_cname_live: "Keep the CNAME record pointing to:",
    domains_remove: "Remove",

    address_legend: "Short address",
    address_domain_label: "Domain",
    address_name_label: "Name",
    address_name_rule: "Use lowercase letters without accents, numbers and hyphens. No hyphen at the start or end.",
    editor_title: "Change this link",
    editor_url_label: "Destination",
    editor_save: "Change destination",
    editor_saving: "Changing",
    editor_hint: "The change is immediate. Past clicks stay counted.",
    editor_changed: "Destination changed.",
    editor_remove: "Remove link",
    editor_remove_warning: "The address stops working and the name is free again.",

    tokens_limit: "You reached the token limit. Revoke one to create another.",
    tokens_revoke_confirm: "Yes, revoke",
    tokens_revoked: "revoked.",
    tokens_revoke_failed: "Could not confirm the revocation. Treat the token as still working.",
};

static PT_BR: Strings = Strings {
    document_title: "Oxid",
    document_description: "Encurtador de URL de alta performance em Rust",
    thesis_lead: "Link longo entra. ",
    thesis_turn: "Sete caracteres saem.",
    url_label: "URL longa",
    url_placeholder: "https://exemplo.com/um/caminho/bem/longo",
    shorten: "Encurtar",
    shortening: "Encurtando",
    copy: "Copiar",
    copied: "Copiado",
    vault_title: "Neste navegador",
    vault_empty: "Nada aqui ainda. Encurte um link e ele fica neste aparelho.",
    vault_note: "Guardado só neste navegador até você entrar em uma conta: aí os links passam para ela. Remover um link daqui não o desativa: quem tiver o link continua sendo redirecionado.",
    storage_error: "Este navegador recusou salvar a lista. Copie o link antes de sair.",
    link_one: "link",
    link_many: "links",
    chars_saved: "caracteres economizados",
    remove_prefix: "Remover desta lista:",
    language_group: "Idioma",
    nav_label: "Principal",
    copy_failed: "Não deu para copiar",
    domains_title: "Domínios",

    error_unreachable: "O servidor não respondeu. Confira sua conexão e tente de novo.",
    error_too_many: "Muitos pedidos seguidos. Espere alguns segundos e tente de novo.",
    error_server: "Algo falhou do nosso lado. Tente de novo em instantes.",
    error_signed_out: "Sua sessão terminou. Entre de novo.",
    error_credentials: "E-mail ou senha incorretos.",
    error_url: "Isso não parece um endereço da web. Ele precisa começar com http:// ou https:// e não ter espaços.",
    error_url_too_long: "Este endereço é longo demais para encurtar.",
    error_link_spent: "Este link expirou ou já foi usado. Peça outro.",
    error_alias_taken: "Este nome já está em uso ou é reservado neste domínio.",
    error_domain_taken: "Outra conta já provou este domínio. Apague o registro TXT antigo em _oxid e verifique de novo.",
    error_domain_in_use: "Este domínio ainda tem links. Remova os links primeiro.",
    error_domain_crowded: "Este domínio já tem 5 endereços ligados, somando todas as contas. Remova um e verifique de novo.",
    error_domain_gone: "Este domínio não está mais disponível na sua conta.",
    error_missing: "Isto não existe mais. Recarregue a página.",
    error_input: "Confira o que foi digitado e tente de novo.",

    sign_in: "Entrar",
    sign_out: "Sair",
    sign_out_all: "Sair de todos os dispositivos",
    account_menu: "Menu da conta",
    sign_up: "Criar conta",
    email_label: "E-mail",
    password_label: "Senha",
    password_hint: "No mínimo 12 caracteres. Tamanho é a única regra.",
    password_confirm_label: "Confirmar senha",
    password_mismatch: "As duas senhas não coincidem.",
    have_account: "Já tem conta?",
    no_account: "Ainda não tem conta?",
    close: "Fechar",
    working: "Enviando",
    vault_account_title: "Na sua conta",
    vault_account_empty: "Nenhum link nesta conta ainda.",
    import_note: "Os links salvos neste navegador entraram na sua conta com códigos novos. Os antigos continuam funcionando.",
    load_more: "Carregar mais",
    stats_open: "Dados",
    stats_title: "Dados do link",
    stats_total: "cliques no total",
    stats_unique: "únicos",
    stats_empty: "Nenhum clique ainda nesta janela.",
    stats_loading: "Carregando…",
    overview_open: "Dados gerais",
    overview_title: "Todos os seus links",

    tokens_menu: "Tokens de API",
    check_inbox_title: "Veja seu e-mail",
    check_inbox_body: "Abra a mensagem que mandamos para este endereço e siga o que ela diz. Se nada chegar, tente entrar.",
    resend: "Enviar de novo",
    resend_hint: "Não recebeu o e-mail de confirmação?",
    resend_sent: "Se este endereço ainda precisa de confirmação, um link está a caminho.",
    back_to_sign_in: "Voltar para entrar",
    forgot_password: "Esqueceu a senha?",
    forgot_title: "Redefinir a senha",
    forgot_body: "Digite o endereço da sua conta e mandamos um link para definir uma nova senha.",
    forgot_send: "Enviar o link",
    forgot_sent: "Se esse endereço tiver conta, um link está a caminho. Ele vale por duas horas.",
    verify_title: "Confirmando seu endereço",
    verify_working: "Um momento.",
    verify_done: "Confirmado. Já pode entrar.",
    reset_title: "Definir nova senha",
    reset_checking: "Conferindo o link.",
    reset_body: "Escolha uma nova senha. Todas as suas sessões abertas serão encerradas.",
    reset_new_password: "Nova senha",
    reset_save: "Salvar",
    reset_done: "Pronto. Entre com a nova senha.",
    tokens_title: "Tokens de API",
    tokens_note: "Um token age na sua conta sem a senha: cria e muda links, lê os cliques e mexe nos domínios. Ele não cria nem revoga tokens. Vale até você revogar ou trocar a senha. Sair de todos os dispositivos não desliga o token.",
    tokens_empty: "Nenhum token ainda.",
    tokens_name_label: "Nome",
    tokens_name_placeholder: "extensão do notebook",
    tokens_create: "Criar token",
    tokens_creating: "Criando",
    tokens_secret_warning: "Copie agora: esta é a única vez que ele aparece. O servidor guarda uma impressão digital, não o token, e não consegue mostrá-lo de novo.",
    tokens_revoke: "Revogar",
    tokens_never_used: "nunca usado",
    tokens_used_prefix: "usado",
    tokens_created_prefix: "criado",
    top_countries: "Países",
    top_devices: "Dispositivos",
    top_referrers: "Origens",
    direct_traffic: "Nenhuma origem ainda.",
    bots_excluded_one: "bot, já no total e fora das listas",
    bots_excluded_many: "bots, já no total e fora das listas",

    retry: "Tentar de novo",
    cancel: "Cancelar",
    loaded: "Carregado.",
    remove_confirm: "Remover mesmo",

    shorten_named_turn: "Sai o nome que você escolher.",

    stats_days: "dias",
    stats_window: "Período",
    stats_stale: "Os números abaixo são os anteriores.",
    stats_retargeted: "O destino mudou em",
    stats_retargeted_note: "Os cliques contam desde antes da troca.",
    stats_click_one: "clique",
    stats_click_many: "cliques",
    stats_range_to: "a",
    stats_per_day: "Cliques por dia",
    stats_other_links: "Outros links",
    stats_partial: "O gráfico e a contagem por dia mostram só os links com mais cliques. Os totais acima incluem outros.",
    stats_country_unknown: "Desconhecido",
    stats_device_mobile: "Celular",
    stats_device_desktop: "Computador",
    stats_device_tablet: "Tablet",
    stats_device_bot: "Bot",
    stats_device_other: "Outro",
    stats_referrer_direct: "Direto",

    domains_intro: "Use o seu domínio nos links da sua conta. Um registro TXT prova que ele é seu.",
    domains_field_label: "Domínio",
    domains_placeholder: "go.suaempresa.com.br",
    domains_add: "Adicionar domínio",
    domains_adding: "Adicionando",
    domains_already_connected: "Esse domínio já está ligado. Veja na lista abaixo.",
    domains_invalid: "Esse domínio não serve. Digite algo como go.suaempresa.com.br. O domínio deste site não vale.",
    domains_limit: "Você chegou ao limite de domínios. Remova um para adicionar outro.",
    domains_empty: "Nenhum domínio ainda.",
    domains_added: "adicionado. Crie o registro TXT mostrado abaixo.",
    domains_removed: "removido.",
    domains_now_verified: "verificado. Agora crie o registro CNAME.",
    domains_status_verified: "Verificado",
    domains_status_pending: "Falta verificar",
    domains_status_opening: "Ainda não está no ar",
    domains_status_live: "No ar",
    domains_now_live: "está no ar.",
    domains_not_live: "Esse domínio ainda não abre. Confira o registro CNAME. Com ele certo, o certificado leva alguns minutos.",
    domains_record_type: "Tipo",
    domains_record_name: "Nome",
    domains_record_value: "Valor",
    domains_verify: "Verificar agora",
    domains_verifying: "Verificando",
    domains_record_missing: "O registro TXT ainda não apareceu. O DNS pode levar alguns minutos. Tente verificar de novo.",
    domains_dns_delay: "A mudança no DNS pode levar alguns minutos para aparecer.",
    domains_setup: "Configurar na Cloudflare",
    domains_setup_hint: "A Cloudflare mostra os registros e cria tudo quando você aprova. Depois volte aqui e verifique. Ou crie à mão:",
    domains_cname_hint: "Aponte o domínio para este site com um registro CNAME:",
    domains_cname_live: "Mantenha o registro CNAME apontando para:",
    domains_remove: "Remover",

    address_legend: "Endereço curto",
    address_domain_label: "Domínio",
    address_name_label: "Nome",
    address_name_rule: "Use letras minúsculas sem acento, números e hífen. Sem hífen no começo ou no fim.",
    editor_title: "Mudar este link",
    editor_url_label: "Destino",
    editor_save: "Trocar destino",
    editor_saving: "Trocando",
    editor_hint: "A troca vale na hora. Os cliques antigos continuam contados.",
    editor_changed: "Destino trocado.",
    editor_remove: "Remover link",
    editor_remove_warning: "O endereço para de funcionar e o nome fica livre.",

    tokens_limit: "Você chegou ao limite de tokens. Revogue um para criar outro.",
    tokens_revoke_confirm: "Revogar mesmo",
    tokens_revoked: "revogado.",
    tokens_revoke_failed: "Não deu para confirmar a revogação. Considere que o token ainda funciona.",
};

#[cfg(test)]
mod tests {
    use super::Locale;

    #[test]
    fn primary_subtag_decides() {
        assert_eq!(Locale::from_tag("pt-BR"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("pt"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("PT-pt"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("en-GB"), Some(Locale::En));
        assert_eq!(Locale::from_tag("fr"), None);
        assert_eq!(Locale::from_tag(""), None);
    }
}
