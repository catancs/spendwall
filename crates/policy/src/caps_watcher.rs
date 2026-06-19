use crate::actor::PolicyEngine;
use crate::caps_file::CapsFile;
use crate::types::{Cap, PolicyState};
use notify_debouncer_full::{new_debouncer, notify::RecursiveMode, DebouncedEvent};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Duration;
use tracing::{error, info, warn};

/// Watches `caps.toml` and pushes a fresh `PolicyState` into `PolicyEngine`
/// every time the file changes. Mirrors the shape of `ConfigWatcher` /
/// `PricingWatcher` in `spendwall-config`: notify-debouncer runs on a
/// dedicated std thread, last-good semantics on parse error, and the watch
/// path is canonicalized once at startup so per-event path equality survives
/// the `/var` → `/private/var` symlink quirk on macOS.
///
/// Reload semantics:
/// - The new `PolicyState` keeps `kill_switch_global = false`. Hot-reload
///   intentionally does not preserve a panel-set kill switch — operators can
///   re-toggle from the panel after a reload, and clobbering the file would
///   be more surprising than dropping the runtime flag.
/// - Counters (running totals per cap) are preserved by the actor: caps that
///   keep the same `CapId` retain their window state. Renamed caps reset.
/// - `extra_caps` (the synthetic per-key budget caps materialized at startup)
///   are re-appended on every reload so a `caps.toml` edit never silently drops
///   per-key budget enforcement. They are static for the daemon's lifetime in
///   M4 VK3 (no `auth.toml` watcher yet — that arrives in VK4), so a clone of
///   the startup set is the correct source on each reload.
pub struct CapsWatcher {
    _thread: std::thread::JoinHandle<()>,
}

impl CapsWatcher {
    pub fn start(path: PathBuf, policy: PolicyEngine, extra_caps: Vec<Cap>) -> Result<Self, std::io::Error> {
        let (tx, rx) = channel::<Result<Vec<DebouncedEvent>, Vec<notify_debouncer_full::notify::Error>>>();
        let mut debouncer = new_debouncer(Duration::from_millis(300), None, tx)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let parent = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        debouncer
            .watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        let watch_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        // Capture the current tokio runtime so the std::thread below can
        // bridge file events back into the async PolicyEngine actor. Panics
        // if `start` is called outside a tokio context — matches the
        // expectation that watchers are only started from `wire.rs::run`.
        let rt = tokio::runtime::Handle::current();
        let thread = std::thread::Builder::new().name("spendwall-caps-watch".into()).spawn(move || {
            let _keepalive = debouncer;
            while let Ok(result) = rx.recv() {
                match result {
                    Ok(events) => {
                        let touched = events.iter().any(|e| e.paths.iter().any(|p| p == &watch_path));
                        if !touched {
                            continue;
                        }
                        match CapsFile::load_from_path(&watch_path) {
                            Ok(file) => {
                                let mut caps = file.caps;
                                caps.extend(extra_caps.iter().cloned());
                                let count = caps.len();
                                let state = PolicyState { caps, kill_switch_global: false };
                                match rt.block_on(policy.replace_state(state)) {
                                    Ok(()) => info!(count, "caps reloaded from {watch_path:?}"),
                                    Err(e) => warn!("caps reload: replace_state failed: {e}"),
                                }
                            }
                            Err(e) => warn!("caps reload rejected, keeping last-good: {e}"),
                        }
                    }
                    Err(errs) => error!("caps watcher errors: {errs:?}"),
                }
            }
        })?;
        Ok(Self { _thread: thread })
    }
}
