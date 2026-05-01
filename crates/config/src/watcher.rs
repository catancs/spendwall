use crate::pricing_handle::PricingHandle;
use crate::schema::PricingTable;
use crate::{Config, ConfigHandle};
use notify_debouncer_full::{new_debouncer, notify::RecursiveMode, DebouncedEvent};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Duration;
use tracing::{error, info, warn};

pub struct ConfigWatcher {
    _thread: std::thread::JoinHandle<()>,
}

impl ConfigWatcher {
    pub fn start(path: PathBuf, handle: ConfigHandle) -> Result<Self, std::io::Error> {
        let (tx, rx) = channel::<Result<Vec<DebouncedEvent>, Vec<notify_debouncer_full::notify::Error>>>();
        let mut debouncer = new_debouncer(Duration::from_millis(300), None, tx)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let parent = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        debouncer
            .watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        // Canonicalize once at startup so the per-event path equality check
        // is robust to symlinks: macOS FSEvents always reports canonical
        // paths (e.g. `/private/var/...`), but a user (or `tempfile`) may
        // hand us a symlinked path (e.g. `/var/...`). Without this, every
        // event gets filtered out and the watcher silently fails to
        // reload. The fallback to `path.clone()` covers the case where the
        // file doesn't yet exist at startup — `canonicalize` requires the
        // path to resolve. Pinned by `watcher_swaps_handle_on_file_change`
        // (which uses tempdir paths under `/var/...` on macOS).
        let watch_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let thread = std::thread::Builder::new().name("spendwall-config-watch".into()).spawn(move || {
            let _keepalive = debouncer; // keep watcher alive in this thread
            while let Ok(result) = rx.recv() {
                match result {
                    Ok(events) => {
                        let touched = events.iter().any(|e| e.paths.iter().any(|p| p == &watch_path));
                        if !touched {
                            continue;
                        }
                        match Config::load_from_path(&watch_path) {
                            Ok(cfg) => {
                                handle.swap(cfg);
                                info!("config reloaded from {watch_path:?}");
                            }
                            Err(e) => warn!("config reload rejected, keeping last-good: {e}"),
                        }
                    }
                    Err(errs) => error!("watcher errors: {errs:?}"),
                }
            }
        })?;
        Ok(Self { _thread: thread })
    }
}

pub struct PricingWatcher {
    _thread: std::thread::JoinHandle<()>,
}

impl PricingWatcher {
    pub fn start(path: PathBuf, handle: PricingHandle) -> Result<Self, std::io::Error> {
        let (tx, rx) = channel::<Result<Vec<DebouncedEvent>, Vec<notify_debouncer_full::notify::Error>>>();
        let mut debouncer = new_debouncer(Duration::from_millis(300), None, tx)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let parent = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        debouncer
            .watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        // See ConfigWatcher::start for the rationale on canonicalization —
        // macOS FSEvents reports `/private/var/...` while tempfile hands
        // out `/var/...`, so without this the per-event path equality
        // check filters out every legitimate event.
        let watch_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let thread = std::thread::Builder::new().name("spendwall-pricing-watch".into()).spawn(move || {
            let _keepalive = debouncer; // keep watcher alive in this thread
            while let Ok(result) = rx.recv() {
                match result {
                    Ok(events) => {
                        let touched = events.iter().any(|e| e.paths.iter().any(|p| p == &watch_path));
                        if !touched {
                            continue;
                        }
                        match PricingTable::load_from_path(&watch_path) {
                            Ok(table) => {
                                handle.swap(table);
                                info!("pricing reloaded from {watch_path:?}");
                            }
                            Err(e) => warn!("pricing reload rejected, keeping last-good: {e}"),
                        }
                    }
                    Err(errs) => error!("pricing watcher errors: {errs:?}"),
                }
            }
        })?;
        Ok(Self { _thread: thread })
    }
}
