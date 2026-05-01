use anyhow::Result;
use axum::Router;
use hyper_util::service::TowerToHyperService;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;

/// Bind a Unix domain socket at `path` (mode 0600), serve `app` over HTTP/1
/// until `cancel` fires, then unlink the socket and return.
///
/// Stale-socket recovery: if `path` already exists (e.g. a previous crash),
/// we unlink it before bind — otherwise `bind()` returns EADDRINUSE.
pub async fn serve_uds(path: PathBuf, app: Router, cancel: CancellationToken) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    tracing::info!("sdk_api UDS listening on {}", path.display());

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("sdk_api UDS shutdown requested");
                let _ = std::fs::remove_file(&path);
                return Ok(());
            }
            accepted = listener.accept() => {
                let (stream, _addr) = accepted?;
                // axum::Router is `Clone` + `Service<Request<Body>>`. We wrap
                // it in TowerToHyperService so hyper's http1 builder accepts
                // it as a hyper service.
                let svc = TowerToHyperService::new(app.clone());
                tokio::spawn(async move {
                    let io = hyper_util::rt::TokioIo::new(stream);
                    if let Err(err) = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, svc)
                        .await
                    {
                        tracing::debug!("sdk_api UDS connection ended: {err}");
                    }
                });
            }
        }
    }
}
