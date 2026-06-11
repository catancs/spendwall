pub mod spawn;
pub use spawn::{DaemonOpts, TestDaemon};

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spawn_test_daemon_serves_health() {
        let daemon = TestDaemon::start().await.unwrap();
        let url = format!("{}/api/health", daemon.base_url());
        let resp = reqwest::get(&url).await.unwrap();
        assert!(resp.status().is_success());
        daemon.shutdown().await;
    }
}
