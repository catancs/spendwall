//! `spendwall init` seeds `pricing.toml` from the canonical bundled table.
//!
//! There is a single source of truth — `spendwall_config::DEFAULT_PRICING_TOML`
//! (cents per 1,000,000 tokens) — re-exported here so `commands::init` can
//! write it verbatim and the daemon's runtime defaults can never drift from
//! the file shipped on disk.
pub use spendwall_config::DEFAULT_PRICING_TOML;
