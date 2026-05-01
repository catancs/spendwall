use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpendEvent;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent;
