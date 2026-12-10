use trading_ai_bot::{
    config::Config,
    memory::Memory,
    quota::Result,
    risk::{Engine, Policy, Quote, read_json},
};

fn main() -> Result<()> {
    let config = Config::from_env()?;
    if std::env::var("PAPER_SIM_ENABLED").as_deref() != Ok("true") {
        return Err("paper simulation disabled".into());
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [policy, quote] = args.as_slice() else {
        return Err("usage: paper_risk POLICY_JSON QUOTE_JSON".into());
    };
    std::fs::create_dir_all(&config.state_dir)?;
    let policy: Policy = read_json(std::path::Path::new(policy))?;
    let quote: Quote = read_json(std::path::Path::new(quote))?;
    let memory = Memory::open(&config.state_dir.join("ai-memory.sqlite3"))?;
    let mut engine = Engine::open(&config.state_dir.join("paper-risk.sqlite3"))?;
    let event = engine.apply(&policy, &quote, &memory)?;
    let report = serde_json::to_value(&event)?;
    #[cfg(feature = "trading-barter")]
    let report = serde_json::json!({
        "event": report,
        "barter_win_rate": trading_ai_bot::risk::barter_win_rate(&event.account)
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
