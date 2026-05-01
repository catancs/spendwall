use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct ShutdownToken(pub CancellationToken);

impl ShutdownToken {
    pub fn new() -> Self {
        Self(CancellationToken::new())
    }
    pub fn trigger(&self) {
        self.0.cancel();
    }
    pub async fn wait_cancelled(&self) {
        self.0.cancelled().await;
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

#[cfg(unix)]
pub async fn wait_for_signal(token: ShutdownToken) {
    use tokio::signal::unix::{signal, SignalKind};
    let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM");
    let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT");
    tokio::select! {
        _ = sigterm.recv() => tracing::info!("SIGTERM received"),
        _ = sigint.recv()  => tracing::info!("SIGINT received"),
    }
    token.trigger();
}

#[cfg(not(unix))]
pub async fn wait_for_signal(token: ShutdownToken) {
    let _ = tokio::signal::ctrl_c().await;
    token.trigger();
}
