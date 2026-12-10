use std::{
    io::{self, BufReader},
    path::Path,
    sync::mpsc,
    time::Duration,
};
use trading_ai_bot::{
    config::Config,
    memory::{Memory, clock_ns},
    quota::Result,
    replay::{Mode, Runner, Settings, read_input},
    risk::{Policy, read_json},
};

fn main() -> Result<()> {
    let config = Config::from_env()?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, symbol, policy, source, output] = args.as_slice() else {
        return Err(
            "usage: replay_paper replay|paper SYMBOL POLICY_JSON MEMORY_DB OUTPUT_DB".into(),
        );
    };
    let mode = match mode.as_str() {
        "replay" => Mode::Replay,
        "paper" if std::env::var("PAPER_SIM_ENABLED").as_deref() == Ok("true") => Mode::Paper,
        _ => return Err("invalid mode or paper simulation disabled".into()),
    };
    std::fs::create_dir_all(&config.state_dir)?;
    let source = Path::new(source).canonicalize()?;
    let output = Path::new(output);
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let target = parent.join(output.file_name().ok_or("invalid output filename")?);
    if target == source || target.exists() && target.canonicalize()? == source {
        return Err("output cannot be memory source".into());
    }
    // Replay must be a fresh run, paper mode may resume its own immutable state.
    if mode == Mode::Replay {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
    }
    let policy: Policy = read_json(Path::new(policy))?;
    let memory = Memory::open_read_only(&source)?;
    let mut runner = Runner::open(
        &target,
        Settings {
            mode,
            symbol: symbol.clone(),
            max_gap_seconds: 5,
            policy,
        },
    )?;
    if mode == Mode::Replay {
        let mut reader = BufReader::new(io::stdin().lock());
        while let Some(input) = read_input(&mut reader)? {
            runner.apply(&input, &memory, None)?;
        }
        println!("{}", serde_json::to_string_pretty(&runner.summary()?)?);
        return Ok(());
    }
    let (tx, rx) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(io::stdin().lock());
        loop {
            let result = read_input(&mut reader);
            let terminal = !matches!(result, Ok(Some(_)));
            if tx.send(result).is_err() || terminal {
                break;
            }
        }
    });
    let mut warned = false;
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(Some(mut input))) => {
                if warned {
                    input.continuous = false;
                }
                let now = clock_ns()?;
                if now
                    .checked_sub(input.quote.observed_ns)
                    .is_none_or(|age| age > 5_000_000_000)
                {
                    warned = true;
                    eprintln!("PAPER_FEED stale_or_future_quote; no fill");
                    continue;
                }
                // A reconnect may replay old records; skip them without changing state.
                if input.quote.observed_ns <= runner.summary()?.stats.last_ns {
                    continue;
                }
                let event = runner.apply(&input, &memory, Some(now))?;
                warned = false;
                if event.status != "flat" && event.status != "hold" {
                    println!("{}", serde_json::to_string(&event)?);
                }
            }
            Ok(Ok(None)) => return Err("paper quote stream ended; no synthetic exit".into()),
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !warned {
                    eprintln!("PAPER_FEED unavailable; no synthetic fill or entry");
                }
                warned = true;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("quote reader stopped".into()),
        }
    }
}
