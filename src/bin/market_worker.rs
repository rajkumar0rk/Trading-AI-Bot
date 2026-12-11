use std::path::Path;
use trading_ai_bot::{
    config::Config,
    feed,
    memory::{Memory, clock_ns},
    quota::Result,
    replay::{Mode, Runner, Settings},
    risk::{Policy, read_json},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode, symbol] if mode == "observe" => {
            feed::run(&config.state_dir, symbol, |_| Ok(())).await
        }
        [mode, symbol, policy]
            if mode == "paper" && std::env::var("PAPER_SIM_ENABLED").as_deref() == Ok("true") =>
        {
            let suffix = match symbol.as_str() {
                "BTCUSD" => "btc",
                "ETHUSD" => "eth",
                _ => return Err("invalid symbol".into()),
            };
            let p: Policy = read_json(Path::new(policy))?;
            std::fs::create_dir_all(&config.state_dir)?;
            let memory_path = config.state_dir.join("ai-memory.sqlite3");
            Memory::open(&memory_path)?;
            let memory = Memory::open_read_only(&memory_path)?;
            let mut runner = Runner::open(
                &config.state_dir.join(format!("paper-{suffix}.sqlite3")),
                Settings {
                    mode: Mode::Paper,
                    symbol: symbol.clone(),
                    max_gap_seconds: 5,
                    policy: p,
                },
            )?;
            feed::run(&config.state_dir, symbol, |q| {
                let now = clock_ns()?;
                if now
                    .checked_sub(q.quote.observed_ns)
                    .is_none_or(|a| a > 5_000_000_000)
                {
                    return Err("paper quote expired".into());
                }
                let event = runner.apply(&q, &memory, Some(now))?;
                if !matches!(event.status.as_str(), "flat" | "hold") {
                    println!("{}", serde_json::to_string(&event)?);
                }
                Ok(())
            })
            .await
        }
        _ => Err("usage: market_worker observe SYMBOL | paper SYMBOL POLICY_JSON (opt-in)".into()),
    }
}
