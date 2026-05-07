use tracing_subscriber::{prelude::*, EnvFilter};

/// Install a process-wide tracing subscriber. We use `set_global_default`
/// rather than `set_default` because watchers (CapsWatcher, ConfigWatcher,
/// PricingWatcher) run on `std::thread::spawn`'d threads that do not inherit
/// thread-local subscribers — their `info!`/`warn!` calls would otherwise
/// silently land in the void. Returns `Ok` on first call; subsequent calls
/// in the same process (e.g. tests) are no-ops and return `Err`, which the
/// caller can ignore.
pub fn build_subscriber(level: &str) -> Result<(), tracing::subscriber::SetGlobalDefaultError> {
    let filter = EnvFilter::try_new(level).or_else(|_| EnvFilter::try_new("info")).unwrap();
    let sub =
        tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer().with_target(true));
    tracing::subscriber::set_global_default(sub)
}
