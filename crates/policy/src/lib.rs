pub mod actor;
pub mod counter;
pub mod evaluate;
pub mod kill_switch;
pub mod types;

pub use actor::{PolicyCommand, PolicyEngine};
pub use evaluate::{evaluate, SpendRequest};
pub use kill_switch::KillSwitchMap;
pub use types::{Cap, Period, PolicyError, PolicyState, SerializableCap, SerializableSnapshot};

#[cfg(test)]
mod actor_tests;
#[cfg(test)]
mod counter_tests;
#[cfg(test)]
mod evaluate_tests;
#[cfg(test)]
mod kill_switch_tests;
#[cfg(test)]
mod types_tests;
