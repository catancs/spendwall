//! Spendwall HTTP-on-loopback reverse proxy for Anthropic + OpenAI.
//!
//! Modules and re-exports are added incrementally by Phase 3-4 tasks.

pub mod body;
pub mod header;

#[cfg(test)]
mod body_tests;
#[cfg(test)]
mod header_tests;
