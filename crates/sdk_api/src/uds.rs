use crate::peer_capture;
use anyhow::Result;
use axum::Router;
use hyper_util::service::TowerToHyperService;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;

/// Bind a Unix domain socket at `path` (mode 0600), serve `app` over HTTP/1
/// until `cancel` fires, then unlink the socket and return.
///
/// Per-connection peer-cred capture: at every `accept()` we read the peer's
/// pid/uid/exe-path from the kernel, resolve a human label via the curated
/// table + `label_overrides`, and attach the resulting `Arc<PeerInfo>` as
/// an axum `Extension` on a per-connection clone of the Router. Handlers
/// extract it via `Option<Extension<Arc<PeerInfo>>>` — `None` means capture
/// failed (e.g. unusual kernel config) which we treat the same as
/// "anonymous request": cap predicates with a specific `app =` constraint
/// will not bind, fail-closed.
///
/// Stale-socket recovery: if `path` already exists (e.g. a previous crash),
/// we unlink it before bind — otherwise `bind()` returns EADDRINUSE.
pub async fn serve_uds(
    path: PathBuf,
    app: Router,
    label_overrides: Arc<HashMap<String, String>>,
    cancel: CancellationToken,
) -> Result<()> {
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
                // Capture peer creds before spawning the per-connection task —
                // the syscall is fast (one or two getsockopt calls) and we want
                // the result to be available as soon as the first request hits
                // a handler. Capture failures fall through as "anonymous": the
                // Extension is simply not attached.
                let peer = peer_capture::capture(&stream, &label_overrides).map(Arc::new);
                if let Some(p) = &peer {
                    tracing::debug!(
                        pid = p.pid,
                        uid = p.uid,
                        app = ?p.app_label,
                        "uds peer captured"
                    );
                }
                let mut svc_router = app.clone();
                if let Some(p) = peer {
                    svc_router = svc_router.layer(axum::Extension(p));
                }
                let svc = TowerToHyperService::new(svc_router);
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
