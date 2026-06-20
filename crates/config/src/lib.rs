pub mod config_write;
pub mod handle;
pub mod paths;
pub mod pricing_handle;
pub mod schema;
pub mod tokenizer;
pub mod watcher;

pub use handle::ConfigHandle;
pub use pricing_handle::PricingHandle;
pub use schema::{
    AlertsConfig, AuthCfg, AuthMode, Config, ConfigError, EmailAlertConfig, OidcCfg, ProviderCfg,
    RateLimitCfg, TokenizerSection, DEFAULT_PRICING_TOML,
};
pub use tokenizer::{ProviderTokenizer, TokenizerError, TokenizerHandle};
pub use watcher::ConfigWatcher;

#[cfg(test)]
mod config_write_tests;
#[cfg(test)]
mod handle_tests;
#[cfg(test)]
mod paths_tests;
#[cfg(test)]
mod pricing_tests;
#[cfg(test)]
mod schema_tests;
#[cfg(test)]
mod tokenizer_tests;
#[cfg(test)]
mod watcher_tests;
