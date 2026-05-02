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
use hyperlocal::{UnixClientExt, UnixConnector, Uri as UnixUri};
use std::path::PathBuf;

/// Per-1k-token pricing for a (provider, model) pair, as returned by
/// `/v1/pricing/lookup`. Mirrors `spendwall_config::schema::ModelPrice` but
/// kept private to avoid the MCP crate depending on `spendwall-config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceRow {
    pub input_cents_per_1k: i64,
    pub output_cents_per_1k: i64,
}

/// Read-only daemon view used by the MCP tool handlers.
///
/// Two methods only — both are pure HTTP GETs against the SDK API. Errors
/// are returned as `anyhow::Error`; tools translate them into
/// `ToolError::Daemon` for the wire response.
#[async_trait]
pub trait SnapshotClient: Send + Sync {
    async fn snapshot(&self) -> Result<serde_json::Value>;
    async fn lookup_price(&self, provider: &str, model: &str) -> Result<Option<PriceRow>>;
}

/// Production HTTP-over-UDS client. Cheap to construct; safe to clone (the
/// underlying `hyper-util` legacy client is `Arc`-backed internally).
#[derive(Clone)]
pub struct UdsSnapshotClient {
    uds_path: PathBuf,
    bearer: String,
    client: hyper_util::client::legacy::Client<UnixConnector, Full<bytes::Bytes>>,
}

impl UdsSnapshotClient {
    pub fn new(uds_path: PathBuf, bearer: String) -> Self {
        Self {
            uds_path,
            bearer,
            client: hyper_util::client::legacy::Client::unix(),
        }
    }

    async fn get(&self, path_and_query: &str) -> Result<(http::StatusCode, bytes::Bytes)> {
        let url: hyper::Uri = UnixUri::new(&self.uds_path, path_and_query).into();
        let req = hyper::Request::builder()
            .method("GET")
            .uri(url)
            .header("authorization", format!("Bearer {}", self.bearer))
            .body(Full::new(bytes::Bytes::new()))
            .with_context(|| "build GET request")?;
        let resp = self
            .client
            .request(req)
            .await
            .with_context(|| format!("daemon UDS call to {path_and_query}"))?;
        let status = resp.status();
        let body = resp
            .into_body()
            .collect()
            .await
            .with_context(|| "read response body")?
            .to_bytes();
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
        let v: serde_json::Value = serde_json::from_slice(&body)
            .with_context(|| "parse /v1/policy/snapshot JSON")?;
        Ok(v)
    }

    async fn lookup_price(&self, provider: &str, model: &str) -> Result<Option<PriceRow>> {
        // Query string is constructed manually rather than via `url::Url` to
        // avoid pulling in a transitive dep just for percent-encoding two
        // short identifiers (provider + model are ASCII tokens).
        let q = format!(
            "/v1/pricing/lookup?provider={}&model={}",
            urlencode(provider),
            urlencode(model)
        );
        let (status, body) = self.get(&q).await?;
        if status == http::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(anyhow!(
                "daemon returned {status} for {q}: {}",
                String::from_utf8_lossy(&body)
            ));
        }
        #[derive(serde::Deserialize)]
        struct Resp {
            input_cents_per_1k: i64,
            output_cents_per_1k: i64,
        }
        let r: Resp = serde_json::from_slice(&body).with_context(|| "parse pricing JSON")?;
        Ok(Some(PriceRow {
            input_cents_per_1k: r.input_cents_per_1k,
            output_cents_per_1k: r.output_cents_per_1k,
        }))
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
    pricing: std::collections::HashMap<(String, String), PriceRow>,
    fail_with: Option<String>,
}

impl FakeSnapshotClient {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn with_snapshot(snapshot: serde_json::Value) -> Self {
        Self { snapshot: Some(snapshot), ..Self::default() }
    }

    pub fn with_pricing_for(provider: &str, model: &str, input: i64, output: i64) -> Self {
        let mut s = Self::default();
        s.pricing.insert(
            (provider.to_string(), model.to_string()),
            PriceRow { input_cents_per_1k: input, output_cents_per_1k: output },
        );
        s
    }

    pub fn failing(msg: &str) -> Self {
        Self { fail_with: Some(msg.to_string()), ..Self::default() }
    }
}

#[async_trait]
impl SnapshotClient for FakeSnapshotClient {
    async fn snapshot(&self) -> Result<serde_json::Value> {
        if let Some(m) = &self.fail_with {
            return Err(anyhow!(m.clone()));
        }
        Ok(self.snapshot.clone().unwrap_or_else(|| {
            serde_json::json!({"caps": [], "kill_switch_global": false})
        }))
    }

    async fn lookup_price(&self, provider: &str, model: &str) -> Result<Option<PriceRow>> {
        if let Some(m) = &self.fail_with {
            return Err(anyhow!(m.clone()));
        }
        Ok(self.pricing.get(&(provider.to_string(), model.to_string())).copied())
    }
}
