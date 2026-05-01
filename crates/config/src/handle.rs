use crate::Config;
use arc_swap::{ArcSwap, Guard};
use std::sync::Arc;

#[derive(Clone)]
pub struct ConfigHandle(Arc<ArcSwap<Config>>);

impl ConfigHandle {
    pub fn new(cfg: Config) -> Self {
        Self(Arc::new(ArcSwap::from_pointee(cfg)))
    }
    pub fn load(&self) -> Guard<Arc<Config>> {
        self.0.load()
    }
    pub fn swap(&self, cfg: Config) {
        self.0.store(Arc::new(cfg));
    }
}
