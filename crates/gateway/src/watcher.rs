//! Hot-reload of `gateway.toml`. Mirrors `CapsWatcher` / `PricingWatcher`:
//! notify-debouncer runs on a dedicated std thread, last-good semantics on
//! parse/validation error, and the watch path is canonicalized once at startup
//! so per-event path equality survives the `/var` → `/private/var` symlink
//! quirk on macOS.
//!
//! Unlike `CapsWatcher`, `GatewayState::reload` is synchronous (it swaps an
//! `ArcSwap` and reconciles per-pool runtime under a `Mutex`), so no tokio
//! handle is needed to bridge the file event back into the gateway.
//!
//! Note: a `gateway.toml` deleted on disk reloads to the inert default (no
//! pools/rules), matching "missing file ⇒ gateway off". Active health probes
//! are NOT reconfigured on reload — see [`crate::GatewayState::spawn_health_probes`].

use crate::config::GatewayConfig;
use crate::GatewayState;
use notify_debouncer_full::{new_debouncer, notify::RecursiveMode, DebouncedEvent};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};

pub struct GatewayWatcher {
    _thread: std::thread::JoinHandle<()>,
}

impl GatewayWatcher {
    /// Start watching `path`; on each change, reload the config into `gateway`.
    /// Best-effort, like `CapsWatcher`: a start failure is returned to the
    /// caller (which logs + ignores), and a bad file at runtime is rejected
    /// while the last-good config keeps serving.
    pub fn start(path: PathBuf, gateway: Arc<GatewayState>) -> Result<Self, std::io::Error> {
        let (tx, rx) =
            channel::<Result<Vec<DebouncedEvent>, Vec<notify_debouncer_full::notify::Error>>>();
        let mut debouncer = new_debouncer(Duration::from_millis(300), None, tx)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let parent = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        debouncer
            .watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        let watch_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let thread = std::thread::Builder::new()
            .name("spendwall-gateway-watch".into())
            .spawn(move || {
                let _keepalive = debouncer;
                while let Ok(result) = rx.recv() {
                    match result {
                        Ok(events) => {
                            let touched =
                                events.iter().any(|e| e.paths.iter().any(|p| p == &watch_path));
                            if !touched {
                                continue;
                            }
                            match GatewayConfig::load_from_path(&watch_path) {
                                Ok(cfg) => match gateway.reload(cfg) {
                                    Ok(()) => info!("gateway config reloaded from {watch_path:?}"),
                                    Err(e) => {
                                        warn!("gateway reload rejected, keeping last-good: {e}")
                                    }
                                },
                                Err(e) => warn!("gateway reload rejected, keeping last-good: {e}"),
                            }
                        }
                        Err(errs) => error!("gateway watcher errors: {errs:?}"),
                    }
                }
            })?;
        Ok(Self { _thread: thread })
    }
}
