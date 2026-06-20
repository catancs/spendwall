//! Virtual scoped keys (M4 VK1).
//!
//! A [`KeyStore`] is the richer evolution of the SDK-API bearer set: each key
//! carries an identity (`id`), an optional allow-list ([`spendwall_core::ScopePredicate`]),
//! an optional per-key [`KeyBudget`], and an optional expiry. It is **additive**
//! to the legacy flat `[bearer] tokens = [...]` form — legacy tokens load as
//! anonymous, unscoped, unlimited, non-expiring keys so existing `auth.toml`
//! files keep working untouched.
//!
//! VK1 is the loader + constant-time `resolve_key` only. Wiring the store into
//! the SDK API (replacing `BearerStore`), the `key_id` scope axis, per-key budget
//! materialization, and CRUD are later sub-projects (VK2–VK4).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

/// Errors building a [`KeyStore`] from a TOML document.
#[derive(Debug, thiserror::Error)]
pub enum KeyStoreError {
    #[error("auth.toml parse error: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("read {path}: {source}")]
    Io { path: String, source: std::io::Error },
    #[error("duplicate key id: {0}")]
    DuplicateId(String),
}

/// A per-key spend budget, materialized into a synthetic cap in the policy load
/// path (VK3). Kept as raw strings here so `crates/auth` stays free of a policy
/// dependency; period/action are validated when the cap is built or on write.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyBudget {
    pub period: String,
    pub limit_cents: i64,
    pub action: String,
}

/// One virtual key. The on-disk `[[key]]` shape and the in-memory record are the
/// same struct (serde-driven). Legacy `[bearer] tokens` entries are synthesized
/// into anonymous records with an empty scope and no budget/expiry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyRecord {
    pub id: String,
    pub token: String,
    #[serde(default)]
    pub scope: spendwall_core::ScopePredicate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<KeyBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
    /// Optional team scope (Tier 2 §5.2). When set, spend authenticated by this
    /// key is attributed to this team at ingest (the SDK/UDS path reads it off
    /// the resolved key and stamps `SpendEvent.team_id`), so a non-admin team
    /// member sees it and an admin sees all. `None` keeps the legacy behavior:
    /// the key's spend is unassigned (admin-only) unless an agent_assignment
    /// attributes it on the proxy path. Persisted in `auth.toml` as `team_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<i64>,
    /// A legacy `[bearer] tokens` entry — no identity, no scope, no budget.
    /// Anonymous keys are never stamped as a `key_id` on a request and never
    /// bind a per-key cap, so the legacy bearer keeps its old "unscoped" meaning.
    /// Internal flag only — never read from or written to disk.
    #[serde(default, skip)]
    pub anonymous: bool,
}

impl KeyRecord {
    /// An anonymous (legacy `[bearer]`) key: an id + token, no scope/budget/expiry.
    pub fn anonymous(id: String, token: String) -> Self {
        Self {
            id,
            token,
            scope: spendwall_core::ScopePredicate::default(),
            budget: None,
            created_at: None,
            expires_at: None,
            revoked_at: None,
            team_id: None,
            anonymous: true,
        }
    }

    /// The `key_id` to stamp onto a request authenticated by this key: the key's
    /// `id` for a named virtual key, or `None` for an anonymous/legacy bearer
    /// (which keeps the old unscoped, unattributed behavior).
    pub fn key_id(&self) -> Option<&str> {
        if self.anonymous {
            None
        } else {
            Some(self.id.as_str())
        }
    }

    /// A key is valid at `now` when it has not been revoked and is not past its
    /// expiry. An absent `expires_at` means "never expires".
    pub fn is_valid(&self, now: DateTime<Utc>) -> bool {
        if self.revoked_at.is_some() {
            return false;
        }
        match self.expires_at {
            Some(exp) => now < exp,
            None => true,
        }
    }
}

/// On-disk `auth.toml` shape, for the parse step only.
#[derive(Debug, Default, Deserialize)]
struct AuthDoc {
    #[serde(default)]
    bearer: BearerSection,
    /// `[[key]]` tables.
    #[serde(default, rename = "key")]
    keys: Vec<KeyRecord>,
}

#[derive(Debug, Default, Deserialize)]
struct BearerSection {
    #[serde(default)]
    tokens: Vec<String>,
}

/// The set of virtual keys backing the bearer-authed surfaces.
#[derive(Debug, Default, Clone)]
pub struct KeyStore {
    keys: Vec<KeyRecord>,
}

impl KeyStore {
    /// Parse a `KeyStore` from a TOML string. Legacy `[bearer] tokens` become
    /// anonymous keys (`legacy-<i>`) ordered first, followed by the `[[key]]`
    /// records. Rejects duplicate ids (across both sources).
    pub fn from_toml_str(s: &str) -> Result<Self, KeyStoreError> {
        let doc: AuthDoc = toml::from_str(s)?;

        let mut keys: Vec<KeyRecord> = Vec::with_capacity(doc.bearer.tokens.len() + doc.keys.len());
        for (i, token) in doc.bearer.tokens.into_iter().enumerate() {
            keys.push(KeyRecord::anonymous(format!("legacy-{i}"), token));
        }
        keys.extend(doc.keys);

        // Reject duplicate ids so the operator never has two keys answering to
        // the same handle (which would make revoke/audit ambiguous).
        let mut seen = std::collections::HashSet::with_capacity(keys.len());
        for k in &keys {
            if !seen.insert(k.id.as_str()) {
                return Err(KeyStoreError::DuplicateId(k.id.clone()));
            }
        }

        Ok(Self { keys })
    }

    /// Build a store from a list of raw tokens as anonymous/legacy keys. The
    /// test/compat analogue of the old `BearerStore::from_iter`.
    pub fn from_tokens<I: IntoIterator<Item = String>>(tokens: I) -> Self {
        let keys = tokens
            .into_iter()
            .enumerate()
            .map(|(i, t)| KeyRecord::anonymous(format!("legacy-{i}"), t))
            .collect();
        Self { keys }
    }

    /// Load from a path. A missing file yields an empty store (no keys), so a
    /// fresh data dir before self-init is not an error.
    pub fn load_from_path(path: &std::path::Path) -> Result<Self, KeyStoreError> {
        match std::fs::read_to_string(path) {
            Ok(s) => Self::from_toml_str(&s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(KeyStoreError::Io { path: path.display().to_string(), source: e }),
        }
    }

    /// Resolve a presented `Authorization: Bearer <token>` header to its key, or
    /// `None` if no key matches or the matching key is expired/revoked at `now`.
    ///
    /// Constant-time w.r.t. how many keys are configured: every key's token is
    /// compared (no early return) so a caller cannot infer position or count
    /// from timing. The expiry/revoke check happens **after** the compare so
    /// timing does not distinguish "valid token, expired" from "unknown token".
    pub fn resolve_key(&self, auth_header: Option<&str>, now: DateTime<Utc>) -> Option<&KeyRecord> {
        let presented = auth_header?.strip_prefix("Bearer ")?;
        if presented.is_empty() {
            return None;
        }
        let presented_bytes = presented.as_bytes();

        let mut matched: Option<usize> = None;
        for (i, k) in self.keys.iter().enumerate() {
            let kb = k.token.as_bytes();
            if kb.len() == presented_bytes.len() && kb.ct_eq(presented_bytes).into() {
                matched = Some(i);
            }
        }

        let rec = &self.keys[matched?];
        rec.is_valid(now).then_some(rec)
    }

    /// The raw token set (compat accessor for callers that only need to know
    /// whether a token is configured, regardless of scope/validity).
    pub fn tokens(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|k| k.token.as_str())
    }

    /// All key records, in load order (legacy bearers first). Used by the daemon
    /// to materialize per-key `[key.budget]` entries into synthetic caps.
    pub fn records(&self) -> impl Iterator<Item = &KeyRecord> {
        self.keys.iter()
    }

    /// Whether the store holds no keys at all.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// Shared, hot-swappable handle to the live [`KeyStore`], mirroring
/// `spendwall_config`'s `ConfigHandle`/`PricingHandle`. Cloned into the
/// surfaces that authenticate (the SDK API today; the panel in VK4) so a future
/// `AuthWatcher`/CRUD path can `store` a new snapshot without restarting.
pub type KeyHandle = std::sync::Arc<arc_swap::ArcSwap<KeyStore>>;

/// Wrap a [`KeyStore`] in a fresh [`KeyHandle`].
pub fn new_handle(store: KeyStore) -> KeyHandle {
    std::sync::Arc::new(arc_swap::ArcSwap::from_pointee(store))
}

/// Mint a fresh opaque virtual-key secret: `swk_<48 hex chars>` (24 random
/// bytes). Used by the CRUD surfaces (panel + CLI) when creating a key, so both
/// produce the same token shape. The secret is shown once at creation and never
/// returned again.
pub fn generate_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("swk_{}", hex::encode(bytes))
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod keys_tests;
