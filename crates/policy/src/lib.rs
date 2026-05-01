pub mod types;
pub mod counter;
pub mod evaluate;
pub mod actor;
pub mod kill_switch;

pub use types::{Cap, Period, PolicyState};
pub use evaluate::{evaluate, SpendRequest};
pub use actor::{PolicyEngine, PolicyCommand};
pub use kill_switch::KillSwitchMap;

#[cfg(test)] mod types_tests;
#[cfg(test)] mod counter_tests;
#[cfg(test)] mod evaluate_tests;
