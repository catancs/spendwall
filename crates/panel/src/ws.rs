use tokio::sync::broadcast;

#[derive(Clone, Debug)]
pub enum PanelEvent { Heartbeat }

#[derive(Clone)]
pub struct PanelEventSender(pub broadcast::Sender<PanelEvent>);

impl PanelEventSender {
    pub fn new() -> Self { Self(broadcast::channel(1024).0) }
}

// clippy::new_without_default (default lint) requires Default when new()
// takes no parameters and returns Self.
impl Default for PanelEventSender {
    fn default() -> Self { Self::new() }
}
