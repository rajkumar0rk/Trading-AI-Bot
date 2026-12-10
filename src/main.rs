use std::error::Error;
use trading_ai_bot::{config::Config, health, storage};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = Config::from_env()?;
    storage::initialize(&config.state_dir)?;
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    eprintln!(
        "Trading AI Bot listening on {}; orders disabled",
        listener.local_addr()?
    );
    let monitor = match std::env::var("AI_TRIGGER_MONITOR").as_deref() {
        Ok("true") => Some(tokio::spawn(monitor_loop(config.state_dir.clone()))),
        Ok("false") | Err(_) => None,
        Ok(_) => return Err("invalid AI_TRIGGER_MONITOR".into()),
    };
    axum::serve(
        listener,
        health::router()
            .merge(trading_ai_bot::dashboard::router(config.state_dir.clone()))
            .merge(trading_ai_bot::market::router(config.state_dir)),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    if let Some(task) = monitor {
        task.abort();
    }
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

async fn monitor_loop(dir: std::path::PathBuf) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let state = dir.clone();
        match tokio::task::spawn_blocking(move || trading_ai_bot::triggers::scan(&state)).await {
            Ok(Ok(candidates)) => {
                for candidate in candidates {
                    if let Ok(json) = serde_json::to_string(&candidate) {
                        eprintln!("AI_CANDIDATE dry_run=true {json}");
                    }
                }
            }
            _ => eprintln!("AI_CANDIDATE monitor_unavailable"),
        }
    }
}
