//! Filled in Task 11.
use crate::Config;
use std::sync::Arc;
pub struct ConfigHandle(pub Arc<arc_swap::ArcSwap<Config>>);
