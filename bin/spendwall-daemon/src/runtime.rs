use tracing_subscriber::{prelude::*, EnvFilter};

pub fn build_subscriber(level: &str) -> tracing::subscriber::DefaultGuard {
    let filter = EnvFilter::try_new(level)
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap();
    let sub = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_target(true));
    tracing::subscriber::set_default(sub)
}
