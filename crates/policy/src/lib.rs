pub mod actor;
pub mod caps_file;
pub mod caps_watcher;
pub mod caps_write;
pub mod counter;
pub mod evaluate;
pub mod forecast;
pub mod key_caps;
pub mod kill_switch;
pub mod ratelimit;
pub mod ratelimits_file;
pub mod ratelimits_watcher;
pub mod types;

pub use actor::{PolicyCommand, PolicyEngine};
pub use caps_file::{CapsFile, CapsFileError};
pub use caps_watcher::CapsWatcher;
pub use evaluate::{evaluate, SpendRequest};
pub use forecast::{forecast_cap, forecast_cap_calendar, CapForecast};
pub use key_caps::key_budget_cap;
pub use kill_switch::KillSwitchMap;
pub use ratelimit::{LimitKind, RateLimitDecision, RateLimiter};
pub use ratelimits_file::{RateLimit, RateLimitsFile, RateLimitsFileError};
pub use ratelimits_watcher::RateLimitsWatcher;
pub use types::{BudgetReset, Cap, Period, PolicyError, PolicyState, SerializableCap, SerializableSnapshot};

#[cfg(test)]
mod actor_tests;
#[cfg(test)]
mod caps_file_tests;
#[cfg(test)]
mod caps_write_tests;
#[cfg(test)]
mod counter_tests;
#[cfg(test)]
mod evaluate_tests;
#[cfg(test)]
mod kill_switch_tests;
#[cfg(test)]
mod types_tests;
