#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match trading_ai_bot::delta_demo::run(&args).await {
        Ok(report) => println!("{report}"),
        Err(_) => {
            eprintln!(
                "DEMO_BLOCKED: check safe configuration, account evidence or journal; never retry an uncertain write"
            );
            std::process::exit(1);
        }
    }
}
