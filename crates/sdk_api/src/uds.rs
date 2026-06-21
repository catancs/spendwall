use crate::peer_capture;
use anyhow::Result;
use axum::Router;
use hyper_util::service::TowerToHyperService;
use spendwall_core::PeerInfo;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Serve the SDK HTTP/1 API on the platform's local IPC endpoint until `cancel`
/// fires. On Unix this is a `0600` Unix-domain socket at `path`; on Windows it
/// is a named pipe whose name is `path` (e.g. `\\.\pipe\spendwall`), secured to
/// the current user's SID — the same owner-only intent, expressed in each
/// platform's primitive.
///
/// Per-connection peer-cred capture: at every accept we read the peer's
/// pid/uid/exe-path (Unix kernel creds; `GetNamedPipeClientProcessId` on
/// Windows), resolve a human label via the curated table + `label_overrides`,
/// and attach the resulting `Arc<PeerInfo>` as an axum `Extension` on a
/// per-connection clone of the Router. Handlers extract it via
/// `Option<Extension<Arc<PeerInfo>>>` — `None` means capture failed, treated the
/// same as an anonymous request (caps with a specific `app =` constraint will
/// not bind: fail-closed).
pub async fn serve_uds(
    path: PathBuf,
    app: Router,
    label_overrides: Arc<HashMap<String, String>>,
    cancel: CancellationToken,
) -> Result<()> {
    serve_local(path, app, label_overrides, cancel).await
}

/// Spawn a per-connection HTTP/1 server task. The accept + peer-capture half is
/// platform-specific; this half (wrap stream → hyper serve) is identical, so it
/// is generic over any async stream.
fn spawn_serve<S>(stream: S, app: Router, peer: Option<Arc<PeerInfo>>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut svc_router = app;
    if let Some(p) = peer {
        svc_router = svc_router.layer(axum::Extension(p));
    }
    let svc = TowerToHyperService::new(svc_router);
    tokio::spawn(async move {
        let io = hyper_util::rt::TokioIo::new(stream);
        if let Err(err) = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).await {
            tracing::debug!("sdk_api connection ended: {err}");
        }
    });
}

/// Unix: bind a `0600` Unix-domain socket, unlinking any stale socket first
/// (crash recovery — otherwise `bind()` returns EADDRINUSE), and unlink on
/// shutdown.
#[cfg(unix)]
async fn serve_local(
    path: PathBuf,
    app: Router,
    label_overrides: Arc<HashMap<String, String>>,
    cancel: CancellationToken,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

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
                // the syscall is fast and we want the result available before
                // the first request hits a handler. Failures fall through as
                // "anonymous": the Extension is simply not attached.
                let peer = peer_capture::capture(&stream, &label_overrides).map(Arc::new);
                if let Some(p) = &peer {
                    tracing::debug!(pid = p.pid, uid = p.uid, app = ?p.app_label, "uds peer captured");
                }
                spawn_serve(stream, app.clone(), peer);
            }
        }
    }
}

/// Windows: serve over a named pipe secured to the current user. Named pipes
/// have no "bind then accept" — each instance handles one client, so we keep
/// exactly one instance waiting: create the next instance *before* handing the
/// just-connected one off to be served (the canonical race-free loop). The
/// security descriptor restricts the pipe to the current-user SID, mirroring
/// the Unix `0600` socket.
#[cfg(windows)]
async fn serve_local(
    path: PathBuf,
    app: Router,
    label_overrides: Arc<HashMap<String, String>>,
    cancel: CancellationToken,
) -> Result<()> {
    let pipe_name = path.to_string_lossy().into_owned();
    let sd = spendwall_core::winsec::SecurityDescriptor::current_user()
        .map_err(|e| anyhow::anyhow!("build named-pipe security descriptor: {e}"))?;

    let mut server = make_pipe_server(&pipe_name, &sd, true)?;
    tracing::info!("sdk_api named pipe listening on {pipe_name}");

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("sdk_api named pipe shutdown requested");
                return Ok(());
            }
            res = server.connect() => {
                res?;
                let connected = server;
                // Replace the listening instance before serving this one so a
                // client connecting now never sees ERROR_PIPE_BUSY.
                server = make_pipe_server(&pipe_name, &sd, false)?;
                let peer = peer_capture::capture(&connected, &label_overrides).map(Arc::new);
                if let Some(p) = &peer {
                    tracing::debug!(pid = p.pid, app = ?p.app_label, "pipe peer captured");
                }
                spawn_serve(connected, app.clone(), peer);
            }
        }
    }
}

/// Create a named-pipe server instance secured to the current user. The raw
/// `SECURITY_ATTRIBUTES` pointer is built and consumed entirely within this
/// synchronous fn, so it never crosses an `.await` — keeping `serve_local`'s
/// future `Send` (it is `tokio::spawn`ed). Only the `Send` `SecurityDescriptor`
/// is held across awaits in the caller.
#[cfg(windows)]
fn make_pipe_server(
    pipe_name: &str,
    sd: &spendwall_core::winsec::SecurityDescriptor,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut sa = sd.as_security_attributes();
    let sa_ptr = &mut sa as *mut _ as *mut std::ffi::c_void;
    // SAFETY: `sa`/`sa_ptr` are valid for this call; the descriptor lives in
    // `*sd` (outlives the call) and the API does not retain the pointer.
    unsafe {
        ServerOptions::new().first_pipe_instance(first).create_with_security_attributes_raw(pipe_name, sa_ptr)
    }
}
