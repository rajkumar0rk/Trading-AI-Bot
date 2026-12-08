use trading_ai_bot::ai::{Selection, probe};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let provider = args.next().ok_or("expected provider and model")?;
    let model = args.next().ok_or("expected provider and model")?;
    if args.next().is_some() {
        return Err("unexpected arguments".into());
    }
    let selection = Selection::parse(&provider, &model)?;
    let result = probe(selection).await?;
    println!("{}", serde_json::to_string(&result)?);
    if !result.success {
        return Err("unexpected probe response".into());
    }
    Ok(())
}
