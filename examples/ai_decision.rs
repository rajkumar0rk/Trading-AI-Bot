use trading_ai_bot::decision;

#[tokio::main(flavor = "current_thread")]
async fn main() -> trading_ai_bot::quota::Result<()> {
    let mut args = std::env::args().skip(1);
    let symbol = args.next().ok_or("expected BTCUSD or ETHUSD")?;
    if args.next().is_some() {
        return Err("unexpected arguments".into());
    }
    let report = decision::run(&symbol).await?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
