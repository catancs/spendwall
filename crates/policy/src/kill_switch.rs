use dashmap::DashMap;
use spendwall_core::AgentId;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct KillSwitchMap {
    inner: Arc<DashMap<AgentId, CancellationToken>>,
}

impl KillSwitchMap {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn token_for(&self, id: &AgentId) -> CancellationToken {
        self.inner.entry(id.clone()).or_default().clone()
    }
    pub fn cancel(&self, id: &AgentId, reason: String) {
        if let Some(t) = self.inner.get(id) {
            tracing::warn!("kill switch fired for agent={} reason={}", id, reason);
            t.cancel();
        }
    }
    pub fn release(&self, id: &AgentId) {
        self.inner.insert(id.clone(), CancellationToken::new());
    }
}
