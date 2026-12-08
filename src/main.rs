use std::error::Error;
use trading_ai_bot::{config::Config, health, storage};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = Config::from_env()?;
    storage::initialize(&config.state_dir)?;
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    eprintln!(
        "M1 foundation listening on {}; orders disabled",
        listener.local_addr()?
    );
    axum::serve(
        listener,
        health::router().merge(trading_ai_bot::market::router(config.state_dir)),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
