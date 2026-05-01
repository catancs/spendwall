use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PolicyDecision {
    Allowed,
    Blocked,
    ApprovalRequired,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Action {
    Alert,
    Block,
    RequireApproval,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Outcome {
    Success,
    ClientCancelled,
    UpstreamError,
    KillSwitched,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Source {
    Proxy,
    SdkPython,
    SdkTs,
    Mcp,
}
