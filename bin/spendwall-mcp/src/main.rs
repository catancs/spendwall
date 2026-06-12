//! `spendwall-mcp` — MCP server binary speaking JSON-RPC over stdio.
//!
//! Zero-config discovery (each falls through to the next; legacy names first):
//! - socket: `SPENDWALL_UDS_PATH` → `SPENDWALL_SOCKET` → `$SPENDWALL_DIR/spendwall.sock`
//! - token:  `SPENDWALL_BEARER` → `SPENDWALL_TOKEN` → `$SPENDWALL_DIR/auth.toml`
//! - `SPENDWALL_DIR` defaults to `~/.spendwall`; `SPENDWALL_AGENT` names the
//!   agent (default `mcp-agent`).
//!
//! On a default `spendwall init` install, an MCP client config needs zero
//! env entries.

mod discovery;

use anyhow::Context;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    // tracing → stderr only. stdout MUST stay clean for JSON-RPC framing.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rmcp=warn")),
        )
        .init();

    let uds_path = discovery::resolve_socket();
    let bearer = discovery::resolve_token().with_context(|| {
        format!(
            "no Spendwall token found — set SPENDWALL_BEARER or SPENDWALL_TOKEN, \
             or run `spendwall init` so {} exists (path honors SPENDWALL_DIR)",
            discovery::resolve_dir().join("auth.toml").display()
        )
    })?;
    let agent = std::env::var("SPENDWALL_AGENT").unwrap_or_else(|_| "mcp-agent".to_string());
    spendwall_mcp::server::run_stdio(uds_path, bearer, agent).await
}
