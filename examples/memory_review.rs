use trading_ai_bot::{
    config::Config,
    memory::{Memory, clock_ns, read_outcome},
    quota::Result,
};

fn main() -> Result<()> {
    let config = Config::from_env()?;
    std::fs::create_dir_all(&config.state_dir)?;
    let memory = Memory::open(&config.state_dir.join("ai-memory.sqlite3"))?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let now = clock_ns()?;
    match args.as_slice() {
        [command, symbol, split] if command == "review" => {
            let report = memory.review(symbol, split.parse()?, now)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        [command, file] if command == "import-paper" => {
            let outcome = read_outcome(std::path::Path::new(file))?;
            let net = memory.import_paper(&outcome, now)?;
            println!(
                "{}",
                serde_json::json!({"net_usd":net,"provenance":"operator_supplied_paper_unverified"})
            );
        }
        _ => {
            return Err(
                "usage: memory_review review SYMBOL SPLIT_EPOCH_NS | import-paper FILE".into(),
            );
        }
    }
    Ok(())
}
