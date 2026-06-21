//! rmcp `ServerHandler` implementation that exposes the Spendwall MCP tools
//! over JSON-RPC stdio: `get_remaining_budget`, `get_spend_forecast`, and
//! `estimate_cost` (read-only), plus `request_preapproval` — a BLOCKING
//! human-in-the-loop spend approval request that holds until a human resolves
//! it in the panel.
//!
//! Implementation note: this uses the **manual** `ServerHandler` impl rather
//! than rmcp 0.1's `#[tool]` proc macros. Reasons:
//! 1. The macro pipeline depends on `schemars` derives + a specific param
//!    encoding (`#[tool(param)]` extracting top-level kwargs); for this
//!    handful of tools it's less code to write the input schema as a literal
//!    `serde_json::json!{}` and dispatch by name.
//! 2. The manual route keeps `client::SnapshotClient` trait-object-friendly
//!    so the integration e2e can swap in a fake — macro-generated
//!    accessors hard-bind to the concrete service type.
//!
//! Wire shape mirrors what the e2e expects:
//! - `tools/list` → `[{name, description, inputSchema}, ...]`
//! - `tools/call` for `estimate_cost` returns
//!   `Content::text(json!{"cents": ...})`.
//! - `tools/call` for `get_remaining_budget` returns `Content::text(<snapshot json>)`.

use anyhow::{anyhow, Context, Result};
use rmcp::{
    handler::server::tool::{cached_schema_for_type, parse_json_object},
    model::{
        CallToolRequestParam, CallToolResult, Content, Implementation, JsonObject, ListToolsResult,
        PaginatedRequestParam, ServerCapabilities, ServerInfo, Tool,
    },
    service::{RequestContext, RoleServer},
    transport::{stdio, SseServer},
    Error as McpError, ServerHandler, ServiceExt,
};
use serde::Deserialize;
use std::future::Future;
use std::sync::Arc;

use crate::client::{SnapshotClient, UdsSnapshotClient};
use crate::tools::{
    handle_estimate_cost, handle_get_remaining_budget, handle_get_spend_forecast, handle_request_preapproval,
    ToolError,
};

/// rmcp service for Spendwall. Cheap to clone — the inner snapshot client is
/// `Arc`-wrapped because rmcp's `Service` requires `Clone`.
#[derive(Clone)]
pub struct SpendwallMcpService {
    client: Arc<dyn SnapshotClient>,
    agent_id: String,
}

impl SpendwallMcpService {
    pub fn new(client: Arc<dyn SnapshotClient>, agent_id: String) -> Self {
        Self { client, agent_id }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[allow(dead_code)] // fields are read via parse_json_object dispatch
struct GetRemainingBudgetArgs {
    /// Optional agent id; reserved for per-agent scoping. Currently
    /// the snapshot is global so this is accepted-but-ignored.
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[allow(dead_code)] // reserved for per-agent scoping; forecast is global today
struct GetSpendForecastArgs {
    /// Optional agent id; reserved for per-agent scoping. Currently the
    /// forecast is global so this is accepted-but-ignored.
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct EstimateCostArgs {
    provider: String,
    model: String,
    input_tokens: u64,
    #[serde(default)]
    output_tokens: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RequestPreapprovalArgs {
    /// Human-readable description of the spend you want approved.
    requested_action: String,
    /// Estimated cost in US dollars (e.g. 12.50).
    estimated_cost_usd: f64,
    /// Optional rationale shown to the human approver.
    #[serde(default)]
    justification: Option<String>,
    /// How long to wait for a human, in seconds (default 300).
    #[serde(default)]
    ttl_seconds: Option<u64>,
    /// Optional grant scope: provider the grant authorizes (e.g. "anthropic").
    #[serde(default)]
    provider: Option<String>,
    /// Optional grant scope: model glob (e.g. "claude-*").
    #[serde(default)]
    model: Option<String>,
    /// How long a granted budget stays consumable, in seconds
    /// (default 3600, max 86400).
    #[serde(default)]
    valid_for_seconds: Option<u64>,
}

impl SpendwallMcpService {
    /// The tool descriptors advertised on `tools/list`. `pub(crate)` so tests
    /// can assert the same set backs every transport (stdio + SSE/HTTP).
    pub(crate) fn tool_descriptors() -> Vec<Tool> {
        vec![
            Tool {
                name: "get_remaining_budget".into(),
                description: "Return the current spend caps with running window totals \
                    and remaining cents. Read-only snapshot of policy state."
                    .into(),
                input_schema: cached_schema_for_type::<GetRemainingBudgetArgs>(),
            },
            Tool {
                name: "get_spend_forecast".into(),
                description: "Forecast each spend cap's trajectory: trailing run-rate \
                    (cents/day), projected time-to-breach, and a status of \
                    over / at_risk / on_track. Read-only. Call this before a large \
                    run to check whether you are on track to exhaust a budget. \
                    Returns {\"rows\": [{\"id\", \"status\", \
                    \"eta_to_breach_secs\", \"rate_cents_per_day\", ...}]}."
                    .into(),
                input_schema: cached_schema_for_type::<GetSpendForecastArgs>(),
            },
            Tool {
                name: "estimate_cost".into(),
                description: "Estimate the cost in cents of a request given (provider, \
                    model, input_tokens, output_tokens). Returns \
                    {\"cents\": <i64>} or an error if the model is not in \
                    the pricing table."
                    .into(),
                input_schema: cached_schema_for_type::<EstimateCostArgs>(),
            },
            Tool {
                name: "request_preapproval".into(),
                description: "Request human approval for a planned spend BEFORE \
                    incurring it. BLOCKS until a human approves or denies in the \
                    admin panel, or until ttl_seconds elapses (default 300). A \
                    GRANTED approval becomes a spending budget: later calls \
                    matching its scope (provider/model, same agent) are \
                    auto-authorized and draw it down until the budget is \
                    exhausted or valid_for_seconds (default 3600) elapses. \
                    Returns {\"decision\": \"granted\"|\"denied\"|\"timeout\", \
                    \"approval_id\": \"swa_...\"}."
                    .into(),
                input_schema: cached_schema_for_type::<RequestPreapprovalArgs>(),
            },
        ]
    }

    async fn dispatch_tool(&self, name: &str, args: Option<JsonObject>) -> Result<CallToolResult, McpError> {
        match name {
            "get_remaining_budget" => {
                // agent_id is currently ignored, but we still parse so
                // unknown fields fail loudly via serde rather than silently.
                let parsed: GetRemainingBudgetArgs = match args {
                    Some(o) => parse_json_object(o)?,
                    None => GetRemainingBudgetArgs { agent_id: None },
                };
                match handle_get_remaining_budget(&*self.client, parsed.agent_id.as_deref()).await {
                    Ok(json) => Ok(CallToolResult::success(vec![Content::text(json)])),
                    Err(e) => Ok(CallToolResult::error(vec![Content::text(e.to_string())])),
                }
            }
            "get_spend_forecast" => {
                // agent_id is parsed-but-ignored (forecast is global today); parse
                // so unknown fields fail loudly via serde rather than silently.
                let _parsed: GetSpendForecastArgs = match args {
                    Some(o) => parse_json_object(o)?,
                    None => GetSpendForecastArgs { agent_id: None },
                };
                match handle_get_spend_forecast(&*self.client).await {
                    Ok(json) => Ok(CallToolResult::success(vec![Content::text(json)])),
                    Err(e) => Ok(CallToolResult::error(vec![Content::text(e.to_string())])),
                }
            }
            "estimate_cost" => {
                let args =
                    args.ok_or_else(|| McpError::invalid_params("estimate_cost requires arguments", None))?;
                let parsed: EstimateCostArgs = parse_json_object(args)?;
                match handle_estimate_cost(
                    &*self.client,
                    &parsed.provider,
                    &parsed.model,
                    parsed.input_tokens,
                    parsed.output_tokens,
                )
                .await
                {
                    Ok(json) => Ok(CallToolResult::success(vec![Content::text(json)])),
                    Err(e @ ToolError::UnknownModel { .. }) => {
                        Ok(CallToolResult::error(vec![Content::text(e.to_string())]))
                    }
                    Err(e) => Ok(CallToolResult::error(vec![Content::text(e.to_string())])),
                }
            }
            "request_preapproval" => {
                let args = args.ok_or_else(|| {
                    McpError::invalid_params("request_preapproval requires arguments", None)
                })?;
                let parsed: RequestPreapprovalArgs = parse_json_object(args)?;
                match handle_request_preapproval(
                    &*self.client,
                    &self.agent_id,
                    crate::tools::PreapprovalParams {
                        requested_action: parsed.requested_action,
                        estimated_cost_usd: parsed.estimated_cost_usd,
                        justification: parsed.justification,
                        ttl_seconds: parsed.ttl_seconds,
                        provider: parsed.provider,
                        model: parsed.model,
                        valid_for_seconds: parsed.valid_for_seconds,
                    },
                )
                .await
                {
                    Ok(json) => Ok(CallToolResult::success(vec![Content::text(json)])),
                    Err(e) => Ok(CallToolResult::error(vec![Content::text(e.to_string())])),
                }
            }
            other => Err(McpError::invalid_params(format!("unknown tool: {other}"), None)),
        }
    }
}

impl ServerHandler for SpendwallMcpService {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            server_info: Implementation {
                name: "spendwall-mcp".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            instructions: Some(
                "Spendwall cost-control tools. Use get_remaining_budget before \
                spending and estimate_cost to predict a model call's cost from \
                token counts. Use get_spend_forecast to check whether you are on \
                track to breach a budget (trailing run-rate + time-to-breach) \
                before a large run (all three read-only). Use request_preapproval \
                to ask a human to approve a planned spend before incurring it — it \
                BLOCKS until the human approves or denies, or it times out."
                    .into(),
            ),
            ..ServerInfo::default()
        }
    }

    fn list_tools(
        &self,
        _request: PaginatedRequestParam,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, McpError>> + Send + '_ {
        let tools = Self::tool_descriptors();
        async move { Ok(ListToolsResult { tools, next_cursor: None }) }
    }

    fn call_tool(
        &self,
        request: CallToolRequestParam,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResult, McpError>> + Send + '_ {
        let this = self.clone();
        async move { this.dispatch_tool(&request.name, request.arguments).await }
    }
}

/// Serve the Spendwall MCP service over stdio. Blocks until the peer
/// disconnects (i.e. parent process closes our stdin) or `Ctrl-C` arrives.
///
/// `uds_path` and `bearer` are the SDK API socket + token; both must exist
/// before calling this — the function does not retry. Failures here surface
/// as `anyhow::Error` so the binary `main` can print a helpful diagnostic.
pub async fn run_stdio(uds_path: std::path::PathBuf, bearer: String, agent_id: String) -> Result<()> {
    if !uds_path.exists() {
        return Err(anyhow!(
            "SDK UDS not found at {} — run `spendwall init` then `spendwall start` to bring up the daemon.",
            uds_path.display()
        ));
    }
    let client = Arc::new(UdsSnapshotClient::new(uds_path, bearer)) as Arc<dyn SnapshotClient>;
    let service = SpendwallMcpService::new(client, agent_id);
    let running = service.serve(stdio()).await.with_context(|| "rmcp serve over stdio")?;
    running.waiting().await.with_context(|| "rmcp service join")?;
    Ok(())
}

/// Serve the Spendwall MCP service over HTTP on `bind`, using rmcp 0.1.x's
/// **SSE** server transport (`transport-sse-server`). This is the only HTTP
/// MCP server transport rmcp 0.1.5 ships; the newer **streamable-HTTP** server
/// transport (`transport-streamable-http-server`) does not exist until rmcp
/// 0.2+. Endpoints follow rmcp's defaults: `GET /sse` (event stream) and
/// `POST /message?sessionId=...` (client→server JSON-RPC).
///
/// `uds_path`, `bearer`, and `agent_id` are the same daemon deps `run_stdio`
/// takes; the handler is constructed identically so both transports share one
/// `ServerHandler` and one set of tool logic. A fresh `SpendwallMcpService`
/// clone backs each SSE connection.
///
/// Blocks until the server is cancelled (e.g. `Ctrl-C`) or the bind fails.
/// Auth note: unlike the UDS surface, this binds a TCP port with **no bearer
/// check** at the MCP layer — rmcp 0.1's SSE server has no auth hook, so the
/// caller must keep `bind` loopback-only (or front it with an authenticating
/// proxy). The bearer here only authenticates the MCP→daemon UDS hop, not the
/// inbound HTTP client. See the report for the wiring contract.
pub async fn run_http(
    bind: std::net::SocketAddr,
    uds_path: std::path::PathBuf,
    bearer: String,
    agent_id: String,
) -> Result<()> {
    if !uds_path.exists() {
        return Err(anyhow!(
            "SDK UDS not found at {} — run `spendwall init` then `spendwall start` to bring up the daemon.",
            uds_path.display()
        ));
    }
    let client = Arc::new(UdsSnapshotClient::new(uds_path, bearer)) as Arc<dyn SnapshotClient>;
    let service = SpendwallMcpService::new(client, agent_id);

    let sse = SseServer::serve(bind).await.with_context(|| format!("bind MCP SSE server on {bind}"))?;
    // `with_service` spawns the accept loop and returns the server's
    // cancellation token. Each inbound SSE connection gets its own service
    // clone backed by the shared `Arc<dyn SnapshotClient>`.
    let ct = sse.with_service(move || service.clone());

    // Block until the server's cancellation token trips. The daemon supervises
    // shutdown the same way it does `run_stdio` — by ending this task (its drop
    // also cancels the token). This mirrors `run_stdio`'s `waiting()` blocking
    // semantics: the function returns only when the transport is torn down.
    ct.cancelled().await;
    Ok(())
}
