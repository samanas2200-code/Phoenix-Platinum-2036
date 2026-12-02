use anyhow::Result;
use phoenix_sim::ZoneConfig;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let addr = std::env::var("PHOENIX_BIND").unwrap_or_else(|_| "127.0.0.1:7777".into());
    let listener = TcpListener::bind(&addr).await?;
    phoenix_server::run(listener, ZoneConfig::default()).await
}
