use crate::ratelimit::RateLimiter;
use crate::ratelimits_file::RateLimitsFile;
use notify_debouncer_full::{new_debouncer, notify::RecursiveMode, DebouncedEvent};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};

/// Watches `ratelimits.toml` and swaps the parsed rule set into a shared
/// [`RateLimiter`] every time the file changes. Mirrors
/// [`crate::caps_watcher::CapsWatcher`] / `PricingWatcher`: notify-debouncer on
/// a dedicated std thread, last-good semantics on parse error, and the watch
/// path is canonicalized once at startup so per-event path equality survives
/// the `/var` → `/private/var` symlink quirk on macOS.
///
/// Unlike `CapsWatcher` this needs no tokio runtime handle: swapping the rule
/// set ([`RateLimiter::replace_rules`]) is a synchronous `Mutex` operation, not
/// an async actor message.
pub struct RateLimitsWatcher {
    _thread: std::thread::JoinHandle<()>,
}

impl RateLimitsWatcher {
    pub fn start(path: PathBuf, limiter: Arc<RateLimiter>) -> Result<Self, std::io::Error> {
        let (tx, rx) = channel::<Result<Vec<DebouncedEvent>, Vec<notify_debouncer_full::notify::Error>>>();
        let mut debouncer = new_debouncer(Duration::from_millis(300), None, tx)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let parent = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        debouncer
            .watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        // See ConfigWatcher::start for the canonicalization rationale — macOS
        // FSEvents reports `/private/var/...` while tempfile hands out
        // `/var/...`, so without this the per-event path equality check filters
        // out every legitimate event. Fallback to `path.clone()` covers a file
        // that doesn't yet exist at startup.
        let watch_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let thread =
            std::thread::Builder::new().name("spendwall-ratelimits-watch".into()).spawn(move || {
                let _keepalive = debouncer;
                while let Ok(result) = rx.recv() {
                    match result {
                        Ok(events) => {
                            let touched = events.iter().any(|e| e.paths.iter().any(|p| p == &watch_path));
                            if !touched {
                                continue;
                            }
                            match RateLimitsFile::load_from_path(&watch_path) {
                                Ok(file) => {
                                    let count = file.ratelimits.len();
                                    limiter.replace_rules(file.ratelimits);
                                    info!(count, "rate limits reloaded from {watch_path:?}");
                                }
                                Err(e) => {
                                    warn!("rate limits reload rejected, keeping last-good: {e}")
                                }
                            }
                        }
                        Err(errs) => error!("ratelimits watcher errors: {errs:?}"),
                    }
                }
            })?;
        Ok(Self { _thread: thread })
    }
}
