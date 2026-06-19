//! Watches `auth.toml` and propagates virtual-key changes into the running
//! daemon. Mirrors `spendwall_policy::CapsWatcher`, but `auth.toml` feeds two
//! live consumers, so on every change it:
//!
//! 1. reloads the [`KeyStore`] and swaps the shared [`KeyHandle`] — making
//!    scope allow-list / expiry / revoke / new-key authentication take effect;
//! 2. re-materializes each `[key.budget]` into a synthetic cap and pushes them
//!    via `PolicyEngine::replace_budget_caps` — so `spendwall key add --budget …`
//!    enforces without a daemon restart.
//!
//! Last-good semantics: a parse error keeps the previous store entirely; a
//! malformed `[key.budget]` keeps the previous budget caps (enforcement is never
//! silently dropped) while still applying the auth half via the handle swap.

use notify_debouncer_full::{new_debouncer, notify::RecursiveMode, DebouncedEvent};
use spendwall_auth::{KeyHandle, KeyStore};
use spendwall_policy::PolicyEngine;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};

pub struct AuthWatcher {
    _thread: std::thread::JoinHandle<()>,
}

impl AuthWatcher {
    pub fn start(path: PathBuf, key_handle: KeyHandle, policy: PolicyEngine) -> Result<Self, std::io::Error> {
        let (tx, rx) = channel::<Result<Vec<DebouncedEvent>, Vec<notify_debouncer_full::notify::Error>>>();
        let mut debouncer = new_debouncer(Duration::from_millis(300), None, tx)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let parent = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        debouncer
            .watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        let watch_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        // Bridge std-thread file events into the async PolicyEngine actor; see
        // CapsWatcher for the rationale (start must run inside a tokio context).
        let rt = tokio::runtime::Handle::current();
        let thread = std::thread::Builder::new().name("spendwall-auth-watch".into()).spawn(move || {
            let _keepalive = debouncer;
            while let Ok(result) = rx.recv() {
                match result {
                    Ok(events) => {
                        let touched = events.iter().any(|e| e.paths.iter().any(|p| p == &watch_path));
                        if !touched {
                            continue;
                        }
                        let store = match KeyStore::load_from_path(&watch_path) {
                            Ok(s) => s,
                            Err(e) => {
                                warn!("auth reload rejected, keeping last-good: {e}");
                                continue;
                            }
                        };
                        // Re-materialize budgets from the new store *before* moving
                        // it into the handle. A bad [key.budget] keeps the previous
                        // budget caps (never drop enforcement) but still applies the
                        // auth half (revoke/scope/expiry) via the handle swap.
                        let mut budget_caps = Vec::new();
                        let mut budgets_ok = true;
                        for rec in store.records() {
                            if let Some(b) = &rec.budget {
                                match spendwall_policy::key_budget_cap(
                                    &rec.id,
                                    &b.period,
                                    b.limit_cents,
                                    &b.action,
                                ) {
                                    Ok(c) => budget_caps.push(c),
                                    Err(e) => {
                                        warn!(
                                            "invalid [key.budget] for '{}', keeping last-good budgets: {e}",
                                            rec.id
                                        );
                                        budgets_ok = false;
                                        break;
                                    }
                                }
                            }
                        }
                        let count = store.records().count();
                        key_handle.store(Arc::new(store));
                        info!(keys = count, "auth.toml reloaded, key store swapped");
                        if budgets_ok {
                            if let Err(e) = rt.block_on(policy.replace_budget_caps(budget_caps)) {
                                warn!("auth reload: replace_budget_caps failed: {e}");
                            }
                        }
                    }
                    Err(errs) => error!("auth watcher errors: {errs:?}"),
                }
            }
        })?;
        Ok(Self { _thread: thread })
    }
}
