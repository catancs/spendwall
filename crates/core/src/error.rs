use thiserror::Error;

#[derive(Debug, Error)]
pub enum SpendwallError {
    #[error("placeholder")]
    Placeholder,
}
