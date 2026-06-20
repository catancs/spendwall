//! MCP-side daemon client: read-only HTTP-over-UDS calls into the SDK API
//! (`/v1/policy/snapshot` + `/v1/pricing/lookup`). The trait `SnapshotClient`
//! lets `tools::*` be tested with an in-memory fake without spinning up a
//! real socket.
//!
//! Production binds: `UdsSnapshotClient` uses `hyperlocal` + `hyper-util` to
//! issue requests against the daemon's UDS, attaching the bearer token.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use http_body_util::{BodyExt, Full};
#[cfg(unix)]
use hyperlocal::{UnixClientExt, UnixConnector, Uri as UnixUri};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// The hyper client's connector is platform-specific: a Unix-domain-socket
// connector on Unix (hyperlocal), a named-pipe connector on Windows. Both
// produce a connection that satisfies hyper's Read/Write/Connection bounds, so
// the rest of the client (auth header, request/response handling) is identical.
#[cfg(unix)]
type LocalConnector = UnixConnector;
#[cfg(windows)]
type LocalConnector = win_pipe::PipeConnector;

/// Windows named-pipe hyper connector. There is no `hyperlocal` equivalent on
/// Windows, so this small connector dials the daemon's fixed pipe directly.
#[cfg(windows)]
mod win_pipe {
    use hyper_util::rt::TokioIo;
    use std::ffi::OsString;
    use std::future::Future;
    use std::io;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
    use tower::Service;

    /// All pipe instances are momentarily busy (ERROR_PIPE_BUSY).
    const ERROR_PIPE_BUSY: i32 = 231;

    /// Dials a fixed named pipe, ignoring the request URI's authority (the
    /// daemon is always at the same pipe). `TokioIo<NamedPipeClient>` already
    /// implements hyper's Read + Write + Connection, so no wrapper is needed.
    #[derive(Clone)]
    pub struct PipeConnector {
        name: Arc<OsString>,
    }

    impl PipeConnector {
        pub fn new(path: &Path) -> Self {
            Self { name: Arc::new(path.as_os_str().to_os_string()) }
        }
    }

    impl Service<hyper::Uri> for PipeConnector {
        type Response = TokioIo<NamedPipeClient>;
        type Error = io::Error;
        type Future = Pin<Box<dyn Future<Output = io::Result<TokioIo<NamedPipeClient>>> + Send>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _uri: hyper::Uri) -> Self::Future {
            let name = self.name.clone();
            Box::pin(async move {
                // The daemon keeps one server instance waiting, but a burst of
                // clients can momentarily exhaust it between accept and the next
                // create; retry briefly on ERROR_PIPE_BUSY rather than failing.
                let mut attempts = 0u32;
                loop {
                    match ClientOptions::new().open(name.as_os_str()) {
                        Ok(c) => return Ok(TokioIo::new(c)),
                        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < 10 => {
                            attempts += 1;
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                        Err(e) => return Err(e),
                    }
                }
            })
        }
    }
}

/// Pre-approval request payload sent to the daemon's `POST /v1/approvals`
/// route. Serialized 1:1 to the frozen wire contract.
#[derive(Debug, Clone, Serialize)]
pub struct ReqApproval {
    pub agent_id: String,
    pub requested_action: String,
    pub estimated_cost_cents: i64,
    pub justification: Option<String>,
    pub ttl_seconds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_for_seconds: Option<u64>,
}

/// Outcome returned by `POST /v1/approvals`: a decision plus the approval id.
#[derive(Debug, Clone, Deserialize)]
pub struct ApprovalOutcome {
    pub decision: String,
    pub approval_id: String,
}

/// Per-1M-token pricing for a (provider, model) pair, as returned by
/// `/v1/pricing/lookup`. Mirrors `spendwall_config::schema::ModelPrice` but
/// kept private to avoid the MCP crate depending on `spendwall-config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceRow {
    pub input_cents_per_1m: i64,
    pub output_cents_per_1m: i64,
}

/// Read-only daemon view used by the MCP tool handlers.
///
/// Two methods only — both are pure HTTP GETs against the SDK API. Errors
/// are returned as `anyhow::Error`; tools translate them into
/// `ToolError::Daemon` for the wire response.
#[async_trait]
pub trait SnapshotClient: Send + Sync {
    async fn snapshot(&self) -> Result<serde_json::Value>;
    async fn forecast(&self) -> Result<serde_json::Value>;
    async fn lookup_price(&self, provider: &str, model: &str) -> Result<Option<PriceRow>>;
    async fn request_approval(&self, req: ReqApproval) -> Result<ApprovalOutcome>;
}

/// Production HTTP-over-UDS client. Cheap to construct; safe to clone (the
/// underlying `hyper-util` legacy client is `Arc`-backed internally).
#[derive(Clone)]
pub struct UdsSnapshotClient {
    // Read on Unix in `url()` (hyperlocal encodes it into the request URI). On
    // Windows the connector captures the pipe name at construction, so the
    // field is retained for a uniform struct but not read after `new`.
    #[cfg_attr(windows, allow(dead_code))]
    uds_path: PathBuf,
    bearer: String,
    client: hyper_util::client::legacy::Client<LocalConnector, Full<bytes::Bytes>>,
}

impl UdsSnapshotClient {
    pub fn new(uds_path: PathBuf, bearer: String) -> Self {
        #[cfg(unix)]
        let client = hyper_util::client::legacy::Client::unix();
        #[cfg(windows)]
        let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
            .build(win_pipe::PipeConnector::new(&uds_path));
        Self { uds_path, bearer, client }
    }

    /// Build the request URI for `path_and_query`. On Unix hyperlocal encodes
    /// the socket path into the URI host (the connector decodes it); on Windows
    /// the connector dials a fixed pipe, so the authority is a placeholder.
    fn url(&self, path_and_query: &str) -> hyper::Uri {
        #[cfg(unix)]
        let u: hyper::Uri = UnixUri::new(&self.uds_path, path_and_query).into();
        #[cfg(windows)]
        let u: hyper::Uri =
            format!("http://localhost{path_and_query}").parse().expect("local pipe URI is always valid");
        u
    }

    async fn get(&self, path_and_query: &str) -> Result<(http::StatusCode, bytes::Bytes)> {
        let url = self.url(path_and_query);
        let req = hyper::Request::builder()
            .method("GET")
            .uri(url)
            .header("authorization", format!("Bearer {}", self.bearer))
            .body(Full::new(bytes::Bytes::new()))
            .with_context(|| "build GET request")?;
        let resp =
            self.client.request(req).await.with_context(|| format!("daemon UDS call to {path_and_query}"))?;
        let status = resp.status();
        let body = resp.into_body().collect().await.with_context(|| "read response body")?.to_bytes();
        Ok((status, body))
    }

    async fn post(&self, path_and_query: &str, body: Vec<u8>) -> Result<(http::StatusCode, bytes::Bytes)> {
        let url = self.url(path_and_query);
        let req = hyper::Request::builder()
            .method("POST")
            .uri(url)
            .header("authorization", format!("Bearer {}", self.bearer))
            .header("content-type", "application/json")
            .body(Full::new(bytes::Bytes::from(body)))
            .with_context(|| "build POST request")?;
        let resp =
            self.client.request(req).await.with_context(|| format!("daemon UDS call to {path_and_query}"))?;
        let status = resp.status();
        let body = resp.into_body().collect().await.with_context(|| "read response body")?.to_bytes();
        Ok((status, body))
    }
}

#[async_trait]
impl SnapshotClient for UdsSnapshotClient {
    async fn snapshot(&self) -> Result<serde_json::Value> {
        let (status, body) = self.get("/v1/policy/snapshot").await?;
        if !status.is_success() {
            return Err(anyhow!(
                "daemon returned {status} for /v1/policy/snapshot: {}",
                String::from_utf8_lossy(&body)
            ));
        }
        let v: serde_json::Value =
            serde_json::from_slice(&body).with_context(|| "parse /v1/policy/snapshot JSON")?;
        Ok(v)
    }

    async fn forecast(&self) -> Result<serde_json::Value> {
        let (status, body) = self.get("/v1/policy/forecast").await?;
        if !status.is_success() {
            return Err(anyhow!(
                "daemon returned {status} for /v1/policy/forecast: {}",
                String::from_utf8_lossy(&body)
            ));
        }
        let v: serde_json::Value =
            serde_json::from_slice(&body).with_context(|| "parse /v1/policy/forecast JSON")?;
        Ok(v)
    }

    async fn lookup_price(&self, provider: &str, model: &str) -> Result<Option<PriceRow>> {
        // Query string is constructed manually rather than via `url::Url` to
        // avoid pulling in a transitive dep just for percent-encoding two
        // short identifiers (provider + model are ASCII tokens).
        let q = format!("/v1/pricing/lookup?provider={}&model={}", urlencode(provider), urlencode(model));
        let (status, body) = self.get(&q).await?;
        if status == http::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(anyhow!("daemon returned {status} for {q}: {}", String::from_utf8_lossy(&body)));
        }
        #[derive(serde::Deserialize)]
        struct Resp {
            input_cents_per_1m: i64,
            output_cents_per_1m: i64,
        }
        let r: Resp = serde_json::from_slice(&body).with_context(|| "parse pricing JSON")?;
        Ok(Some(PriceRow {
            input_cents_per_1m: r.input_cents_per_1m,
            output_cents_per_1m: r.output_cents_per_1m,
        }))
    }

    async fn request_approval(&self, req: ReqApproval) -> Result<ApprovalOutcome> {
        let body = serde_json::to_vec(&req).with_context(|| "serialize approval request")?;
        let (status, bytes) = self.post("/v1/approvals", body).await?;
        if !status.is_success() {
            return Err(anyhow!(
                "daemon returned {status} for /v1/approvals: {}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        let out: ApprovalOutcome =
            serde_json::from_slice(&bytes).with_context(|| "parse /v1/approvals JSON")?;
        Ok(out)
    }
}

/// Minimal percent-encode for query values: only escapes characters outside
/// the unreserved set (`A-Z a-z 0-9 - _ . ~`). Sufficient for provider/model
/// identifiers, which are ASCII alphanumerics + dashes.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// In-memory fake used by tools_tests + the integration e2e. Lives in this
// module (not under `#[cfg(test)]`) because the integration test crate is a
// separate binary and would not see a test-only definition; keeping it
// always-compiled also costs nothing in the released binary because no
// production code paths reference it.
// ---------------------------------------------------------------------------

/// Test-only stand-in for `UdsSnapshotClient`. Either returns a canned
/// snapshot/pricing pair, or fails with a configurable error.
#[derive(Clone, Default)]
pub struct FakeSnapshotClient {
    snapshot: Option<serde_json::Value>,
    forecast: Option<serde_json::Value>,
    pricing: std::collections::HashMap<(String, String), PriceRow>,
    fail_with: Option<String>,
    approval_outcome: Option<ApprovalOutcome>,
}

impl FakeSnapshotClient {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn with_snapshot(snapshot: serde_json::Value) -> Self {
        Self { snapshot: Some(snapshot), ..Self::default() }
    }

    pub fn with_forecast(forecast: serde_json::Value) -> Self {
        Self { forecast: Some(forecast), ..Self::default() }
    }

    pub fn with_pricing_for(provider: &str, model: &str, input: i64, output: i64) -> Self {
        let mut s = Self::default();
        s.pricing.insert(
            (provider.to_string(), model.to_string()),
            PriceRow { input_cents_per_1m: input, output_cents_per_1m: output },
        );
        s
    }

    pub fn failing(msg: &str) -> Self {
        Self { fail_with: Some(msg.to_string()), ..Self::default() }
    }

    pub fn with_approval(decision: &str, approval_id: &str) -> Self {
        Self {
            approval_outcome: Some(ApprovalOutcome {
                decision: decision.into(),
                approval_id: approval_id.into(),
            }),
            ..Self::default()
        }
    }
}

#[async_trait]
impl SnapshotClient for FakeSnapshotClient {
    async fn snapshot(&self) -> Result<serde_json::Value> {
        if let Some(m) = &self.fail_with {
            return Err(anyhow!(m.clone()));
        }
        Ok(self
            .snapshot
            .clone()
            .unwrap_or_else(|| serde_json::json!({"caps": [], "kill_switch_global": false})))
    }

    async fn forecast(&self) -> Result<serde_json::Value> {
        if let Some(m) = &self.fail_with {
            return Err(anyhow!(m.clone()));
        }
        Ok(self.forecast.clone().unwrap_or_else(|| serde_json::json!({"rows": []})))
    }

    async fn lookup_price(&self, provider: &str, model: &str) -> Result<Option<PriceRow>> {
        if let Some(m) = &self.fail_with {
            return Err(anyhow!(m.clone()));
        }
        Ok(self.pricing.get(&(provider.to_string(), model.to_string())).copied())
    }

    async fn request_approval(&self, _req: ReqApproval) -> Result<ApprovalOutcome> {
        if let Some(m) = &self.fail_with {
            return Err(anyhow!(m.clone()));
        }
        self.approval_outcome.clone().ok_or_else(|| anyhow!("no approval outcome configured"))
    }
}
