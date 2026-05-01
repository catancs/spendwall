pub mod schema;
pub mod paths;
pub mod handle;
pub mod watcher;

pub use schema::{AuthMode, Config, ConfigError};
pub use handle::ConfigHandle;
pub use watcher::ConfigWatcher;

#[cfg(test)] mod schema_tests;
#[cfg(test)] mod paths_tests;
#[cfg(test)] mod handle_tests;
#[cfg(test)] mod watcher_tests;
