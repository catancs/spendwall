//! Spendwall core types: shared across every crate. Single source of truth for
//! `SpendEvent`, `PolicyDecision`, error taxonomy, and ID newtypes.

pub mod decision;
pub mod error;
pub mod event;
pub mod ids;
pub mod peer;
pub mod redaction;
pub mod scope;
#[cfg(windows)]
pub mod winsec;

pub use decision::{
    crosses_approaching, Action, Outcome, PolicyDecision, Source, APPROACHING_THRESHOLD_DENOM,
    APPROACHING_THRESHOLD_NUMER,
};
pub use error::SpendwallError;
pub use event::{AuditEvent, SpendEvent};
pub use ids::{AgentId, ApprovalId, CapId, RequestId};
pub use peer::{resolve_label, PeerInfo};
pub use redaction::{RedactionConfig, RedactionMode};
pub use scope::{ScopeAxes, ScopePredicate};

#[cfg(test)]
mod smoke_tests {
    #[test]
    fn crate_compiles() {
        assert_eq!(2 + 2, 4);
    }
}

#[cfg(test)]
mod ids_tests;

#[cfg(test)]
mod decision_tests;

#[cfg(test)]
mod scope_tests;

#[cfg(test)]
mod event_tests;
