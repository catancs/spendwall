use thiserror::Error;

#[derive(Debug, Error)]
pub enum SpendwallError {
    #[error("config error: {0}")]
    Config(String),
    #[error("audit error: {0}")]
    Audit(String),
    #[error("policy error: {0}")]
    Policy(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("serde: {0}")]
    Serde(#[from] serde_json::Error),
}
