//! Spendwall HTTP-on-loopback reverse proxy for Anthropic + OpenAI.

pub mod anthropic;
pub mod anthropic_count;
pub mod body;
pub mod header;
pub mod openai;
pub mod responses;
pub mod server;

pub(crate) mod alert_emit;
pub(crate) mod audit_emit;
pub(crate) mod cancellation;
pub(crate) mod streaming;

pub use anthropic_count::CountConfig;
pub use server::{build_router, ProxyState};

#[cfg(test)]
mod alert_emit_tests;
#[cfg(test)]
mod anthropic_anomaly_tests;
#[cfg(test)]
mod anthropic_count_tests;
#[cfg(test)]
mod anthropic_tests;
#[cfg(test)]
mod audit_emit_tests;
#[cfg(test)]
mod body_tests;
#[cfg(test)]
mod cancellation_tests;
#[cfg(test)]
mod header_tests;
#[cfg(test)]
mod openai_tests;
#[cfg(test)]
mod responses_tests;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod streaming_tests;
