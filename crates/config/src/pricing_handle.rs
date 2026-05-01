use crate::schema::PricingTable;
use arc_swap::ArcSwap;
use std::sync::Arc;

/// Hot-reloadable handle around a `PricingTable`.
///
/// Mirrors `ConfigHandle`: an `Arc<ArcSwap<T>>` so cheap clones share state
/// and `swap` is a single atomic pointer store. Readers call `snapshot()`
/// to take a fully-owned `Arc<PricingTable>` they can hold across `.await`
/// without keeping the swap guard alive.
#[derive(Clone)]
pub struct PricingHandle {
    inner: Arc<ArcSwap<PricingTable>>,
}

impl PricingHandle {
    pub fn new(initial: PricingTable) -> Self {
        Self { inner: Arc::new(ArcSwap::from_pointee(initial)) }
    }

    /// Take an owned snapshot of the current pricing table. Cheap (one
    /// `Arc` clone). The returned `Arc` is unaffected by subsequent swaps.
    pub fn snapshot(&self) -> Arc<PricingTable> {
        self.inner.load_full()
    }

    pub fn swap(&self, next: PricingTable) {
        self.inner.store(Arc::new(next));
    }
}

impl Default for PricingHandle {
    fn default() -> Self {
        Self::new(PricingTable::default())
    }
}
