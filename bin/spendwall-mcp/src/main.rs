//! `spendwall-mcp` — MCP server binary speaking JSON-RPC over stdio.
//!
//! Reads two env vars:
//! - `SPENDWALL_UDS_PATH` (required): path to the daemon's SDK UDS socket.
//! - `SPENDWALL_BEARER`   (required): bearer token, same one the SDK uses.
//!
//! Logs go to stderr (stdout is reserved for the MCP wire protocol).

use anyhow::Context;
use std::path::PathBuf;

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

    let uds_path = std::env::var("SPENDWALL_UDS_PATH").context(
        "SPENDWALL_UDS_PATH not set — point this at the daemon's SDK UDS \
        (e.g. ~/.spendwall/spendwall.sock)",
    )?;
    let bearer = std::env::var("SPENDWALL_BEARER")
        .context("SPENDWALL_BEARER not set — copy the token from ~/.spendwall/auth.toml")?;

    let uds_path = PathBuf::from(shellexpand::tilde(&uds_path).into_owned());
    let agent = std::env::var("SPENDWALL_AGENT").unwrap_or_else(|_| "mcp-agent".to_string());
    spendwall_mcp::server::run_stdio(uds_path, bearer, agent).await
}
