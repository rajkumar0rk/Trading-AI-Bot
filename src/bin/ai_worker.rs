//! Separate opt-in automatic paper research process. Never submits orders.
use std::{path::Path, time::Duration};
use trading_ai_bot::{
    ai,
    config::Config,
    decision,
    memory::Memory,
    quota::{Policy, Result},
    triggers,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    if std::env::var("AI_AUTO_DISPATCH").as_deref() != Ok("true") {
        return Err("automatic paper analysis disabled".into());
    }
    ai::authorize(
        std::env::var("AI_DECISION_ENABLED").ok().as_deref(),
        std::env::var("AI_FREE_TIER_CONFIRMED").ok().as_deref(),
        std::env::var("AI_PAID_FALLBACK").ok().as_deref(),
    )?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [symbol] = args.as_slice() else {
        return Err("usage: ai_worker BTCUSD|ETHUSD".into());
    };
    if !matches!(symbol.as_str(), "BTCUSD" | "ETHUSD") {
        return Err("unsupported symbol".into());
    }
    let file = std::env::var("AI_QUOTA_FILE")?;
    let candidates = Policy::load(Path::new(&file))?.candidates();
    if !candidates
        .iter()
        .any(|a| candidates.iter().any(|b| a.provider() != b.provider()))
    {
        return Err("two distinct configured providers required".into());
    }
    std::fs::create_dir_all(&config.state_dir)?;
    Memory::open(&config.state_dir.join("ai-memory.sqlite3"))?;
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let dir = config.state_dir.clone();
        let s = symbol.clone();
        let result = tokio::task::spawn_blocking(move || triggers::scan_paper(&dir, &s)).await;
        match result {
            Ok(Ok(candidates)) => {
                for candidate in candidates {
                    // Sequential calls in a separate process; no overlapping analyses
                    // in this worker, no retry storm, persistent quota accounting.
                    match decision::run_paper(&candidate.symbol).await {
                        Ok(_) => eprintln!("AI_AUTO completed {}", candidate.symbol),
                        Err(_) => eprintln!("AI_AUTO rejected {}", candidate.symbol),
                    }
                }
            }
            _ => eprintln!("AI_AUTO trigger unavailable"),
        }
    }
}
