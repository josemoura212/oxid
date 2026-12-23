//! One-time tokens for the two things e-mail proves: that an address is yours,
//! and that you can get back into an account whose password you lost.
//!
//! Opaque and stored, not signed. A JWT would carry the user id in the token
//! itself and save a Redis round trip — and would be impossible to revoke, which
//! is the one property both of these need. A reset link has to die the moment it
//! is used, and a signed token that has "expired in 2 hours" written inside it
//! stays valid for two hours no matter what the server decides.
//!
//! Single use is enforced by `GETDEL`, not by read-then-delete. Two clicks
//! arriving together would both read the same token and both succeed; `GETDEL`
//! is one round trip, so exactly one of them gets a value back.

use redis::{AsyncCommands, aio::ConnectionManager};

use super::{Holder, random_hex, token::digest};

const DEFAULT_NAMESPACE: &str = "oxid";

/// 128 bits, the same reasoning as a session id: a bearer credential with no
/// second factor behind it has to be infeasible to guess.
const TOKEN_BYTES: usize = 16;

/// A day to confirm an address.
///
/// Generous because the cost of expiring is a person who cannot sign in and does
/// not know why, and the token proves possession of a mailbox rather than
/// granting access to an account. Delivery delays, spam folders and "I'll do it
/// tonight" all fit inside a day.
pub const VERIFY_TTL_SECONDS: u64 = 24 * 60 * 60;

/// Two hours to redefine a password.
///
/// Much shorter than the confirmation, and deliberately so: this one **grants
/// access** to an account rather than proving an address. It is also the most
/// likely account-takeover path in the product, which is why it is the one with
/// the tightest window.
pub const RESET_TTL_SECONDS: u64 = 2 * 60 * 60;

/// The e-mail copy quotes this, so it is derived rather than written twice.
pub const RESET_TTL_HOURS: u64 = RESET_TTL_SECONDS / 3600;

/// Messages each e-mail flow may send one address per window.
const MAILS_PER_WINDOW: u64 = 5;
const MAIL_WINDOW_SECONDS: u64 = 60 * 60;

/// An address folded one character at a time, as `citext` compares it.
/// `str::to_lowercase` treats a final sigma and a dotted I differently, and each
/// difference would be a second allowance for one account.
fn folded(email: &str) -> String {
    email
        .chars()
        .filter_map(|c| c.to_lowercase().next())
        .collect()
}

/// What a token is for.
///
/// Part of the key, so a confirmation token can never be spent as a reset. They
/// have different lifetimes and very different consequences, and sharing a
/// keyspace would make "prove you own this address" interchangeable with "let me
/// into this account".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Verify,
    Reset,
}

impl Purpose {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Verify => "v",
            Self::Reset => "r",
        }
    }

    pub const fn ttl_seconds(self) -> u64 {
        match self {
            Self::Verify => VERIFY_TTL_SECONDS,
            Self::Reset => RESET_TTL_SECONDS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OneTimeTokens {
    /// `None` issues nothing and validates nothing. Same posture as
    /// [`crate::auth::session::SessionStore`]: without a store, the honest
    /// behaviour is that the flow cannot succeed, not that it succeeds blindly.
    conn: Option<ConnectionManager>,
    namespace: String,
}

impl OneTimeTokens {
    pub fn new(conn: ConnectionManager) -> Self {
        Self::with_namespace(conn, DEFAULT_NAMESPACE)
    }

    pub fn with_namespace(conn: ConnectionManager, namespace: &str) -> Self {
        Self {
            conn: Some(conn),
            namespace: namespace.to_owned(),
        }
    }

    pub fn disabled() -> Self {
        Self {
            conn: None,
            namespace: DEFAULT_NAMESPACE.to_owned(),
        }
    }

    /// `{ns}:ot:{purpose}:{token}` — the token, mapped to its [`Holder`].
    fn token_key(&self, purpose: Purpose, token: &str) -> String {
        format!("{}:ot:{}:{token}", self.namespace, purpose.as_str())
    }

    /// Counts one message of `flow` against an address. `false` once that flow has
    /// had its share of the window.
    ///
    /// Counted per flow because a signup with a taken address mails its owner no
    /// link. On a shared count, repeating it would use up the messages that carry one.
    ///
    /// Keyed by a digest, so the store never holds who asked for mail.
    pub async fn claim_message(&self, flow: &str, email: &str) -> Result<bool, TokenError> {
        let mut conn = self.conn.clone().ok_or(TokenError::Unavailable)?;
        let key = format!("{}:mail:{flow}:{}", self.namespace, digest(&folded(email)));

        // The key is born with its lifetime, in the same transaction that counts.
        // An `INCR` followed by a separate `EXPIRE` can be cut in between, and the
        // address would never be mailed again.
        let (count,): (u64,) = redis::pipe()
            .atomic()
            .cmd("SET")
            .arg(&key)
            .arg(0)
            .arg("EX")
            .arg(MAIL_WINDOW_SECONDS)
            .arg("NX")
            .ignore()
            .incr(&key, 1)
            .query_async(&mut conn)
            .await?;

        Ok(count <= MAILS_PER_WINDOW)
    }

    /// Issues a token. The ones already issued stay valid.
    ///
    /// Asking takes nothing but an address, so retiring the previous link here
    /// would let anyone keep somebody else's from ever working. Reset links retire
    /// each other through the epoch instead, once one of them is used.
    pub async fn issue(&self, purpose: Purpose, holder: Holder) -> Result<String, TokenError> {
        let mut conn = self.conn.clone().ok_or(TokenError::Unavailable)?;

        let token = random_hex::<TOKEN_BYTES>()?;

        let _: () = conn
            .set_ex(
                self.token_key(purpose, &token),
                holder.encode(),
                purpose.ttl_seconds(),
            )
            .await?;

        Ok(token)
    }

    /// Reads a token without spending it.
    ///
    /// This is what the reset screen calls when it opens: the link has to be
    /// checked before showing a password form, or someone types a new password
    /// into a form that was never going to work. Consuming here instead would
    /// mean the token dies on page load — and a refresh, a second monitor, or a
    /// mail client that pre-fetches links would kill it before anyone typed
    /// anything.
    ///
    /// **`Ok(None)` and `Err` are different answers and the caller must keep them
    /// apart.** `Ok(None)` is "this link is not valid"; `Err` is "we could not
    /// find out". Collapsing them — which this did, by returning a bare `Option`
    /// — told someone holding a perfectly good link that it had expired, and sent
    /// them to ask for another that the same broken Redis could not issue either.
    pub async fn peek(&self, purpose: Purpose, token: &str) -> Result<Option<Holder>, TokenError> {
        let mut conn = self.conn.clone().ok_or(TokenError::Unavailable)?;

        let stored: Option<String> = conn.get(self.token_key(purpose, token)).await?;
        Ok(stored.as_deref().and_then(Holder::decode))
    }

    /// Spends a token. The second caller gets `Ok(None)`.
    ///
    /// `GETDEL` rather than `GET` then `DEL`: two clicks arriving together would
    /// both read the same value and both proceed, which is exactly the race a
    /// single-use token exists to prevent.
    pub async fn consume(
        &self,
        purpose: Purpose,
        token: &str,
    ) -> Result<Option<Holder>, TokenError> {
        let mut conn = self.conn.clone().ok_or(TokenError::Unavailable)?;

        let stored: Option<String> = conn.get_del(self.token_key(purpose, token)).await?;
        Ok(stored.as_deref().and_then(Holder::decode))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("one-time token storage is not available")]
    Unavailable,

    #[error(transparent)]
    Redis(#[from] redis::RedisError),

    #[error("the operating system random source failed: {0}")]
    Random(#[from] getrandom::Error),
}

#[cfg(test)]
mod tests {
    use super::folded;

    #[test]
    fn spellings_of_one_address_share_an_allowance() {
        assert_eq!(folded("Ana@İNFO.example"), "ana@info.example");
        assert_eq!(folded("ΟΔΟΣ@example.com"), "οδοσ@example.com");
    }
}
