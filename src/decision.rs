//! M5: bounded market tools, strict proposals and independent verification.
//! No orders, trading credentials or automatic hosted requests.
use serde::{Deserialize, Serialize};

const MAX_REPLY_BYTES: usize = 4096;
const LEVEL_TOLERANCE: f64 = 0.001;
const MAX_ENTRY_DISTANCE: f64 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Long,
    Short,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Position {
    Flat,
    Open {
        side: Side,
        entry: f64,
        stop: f64,
        target: f64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Indicators {
    pub minutes: u32,
    pub closed_bars: usize,
    pub ema20: Option<f64>,
    pub ema50: Option<f64>,
    pub rsi14: Option<f64>,
    pub atr14: Option<f64>,
    pub trend: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub symbol: String,
    pub source: String,
    pub observed_ns: u64,
    pub price: f64,
    pub frames: Vec<Indicators>,
    pub position: Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Long,
    Short,
    Wait,
    Hold,
    Exit,
    AdjustStop,
    AdjustTarget,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub action: Action,
    pub entry: Option<f64>,
    pub stop: Option<f64>,
    pub target: Option<f64>,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case", deny_unknown_fields)]
pub enum Tool {
    GetMarket {},
    GetIndicators { minutes: u32 },
    GetPosition {},
    GetCandles {},
    GetOrderbook {},
    GetOpenInterest {},
    GetTradeHistory {},
    CalculateTradeCost {},
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Turn {
    Tool { tool: Tool },
    Decision { proposal: Proposal },
}

pub fn parse_turn(text: &str) -> Result<Turn, &'static str> {
    if text.is_empty() || text.len() > MAX_REPLY_BYTES {
        return Err("response size invalid");
    }
    serde_json::from_str(text).map_err(|_| "invalid decision JSON")
}

fn positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

fn near(a: f64, b: f64, scale: f64, tolerance: f64) -> bool {
    positive(a) && positive(b) && positive(scale) && (a - b).abs() / scale <= tolerance
}

fn no_levels(p: &Proposal) -> bool {
    p.entry.is_none() && p.stop.is_none() && p.target.is_none()
}

pub fn validate(context: &Context, p: &Proposal) -> bool {
    if !positive(context.price)
        || p.reason.trim().is_empty()
        || p.reason.len() > 512
        || p.reason.chars().any(char::is_control)
        || [p.entry, p.stop, p.target]
            .into_iter()
            .flatten()
            .any(|n| !positive(n))
    {
        return false;
    }
    match (&context.position, p.action) {
        (Position::Flat, Action::Wait) => no_levels(p),
        (Position::Flat, Action::Long | Action::Short) => {
            let (Some(entry), Some(stop), Some(target)) = (p.entry, p.stop, p.target) else {
                return false;
            };
            near(entry, context.price, context.price, MAX_ENTRY_DISTANCE)
                && if p.action == Action::Long {
                    stop < entry && entry < target
                } else {
                    target < entry && entry < stop
                }
        }
        (Position::Open { .. }, Action::Hold | Action::Exit) => no_levels(p),
        (Position::Open { side, stop, .. }, Action::AdjustStop) => {
            let Some(new_stop) = p.stop else { return false };
            p.entry.is_none()
                && p.target.is_none()
                && match side {
                    Side::Long => *stop <= new_stop && new_stop < context.price,
                    Side::Short => context.price < new_stop && new_stop <= *stop,
                }
        }
        (Position::Open { side, .. }, Action::AdjustTarget) => {
            let Some(target) = p.target else { return false };
            p.entry.is_none()
                && p.stop.is_none()
                && match side {
                    Side::Long => target > context.price,
                    Side::Short => target < context.price,
                }
        }
        _ => false,
    }
}

fn same_level(a: Option<f64>, b: Option<f64>, price: f64) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => near(a, b, price, LEVEL_TOLERANCE),
        _ => false,
    }
}

/// Independent models must agree on action and all supplied levels.
/// The primary proposal is preserved; no synthetic average of model prices.
pub fn consensus(context: &Context, primary: &Proposal, verifier: &Proposal) -> bool {
    validate(context, primary)
        && validate(context, verifier)
        && primary.action == verifier.action
        && same_level(primary.entry, verifier.entry, context.price)
        && same_level(primary.stop, verifier.stop, context.price)
        && same_level(primary.target, verifier.target, context.price)
}

pub fn tool_result(context: &Context, tool: &Tool) -> serde_json::Value {
    use serde_json::json;
    match tool {
        Tool::GetMarket {} => json!({
            "symbol": context.symbol, "source": context.source,
            "observed_ns": context.observed_ns, "price": context.price,
            "price_basis": "public_trade_receive_time_not_executable_quote"
        }),
        Tool::GetIndicators { minutes } => context
            .frames
            .iter()
            .find(|f| f.minutes == *minutes)
            .map_or_else(|| json!({"status":"unsupported_timeframe"}), |f| json!(f)),
        Tool::GetPosition {} => json!({
            "mode": "hypothetical_paper", "position": context.position
        }),
        _ => json!({"status":"unavailable", "note":"Do not infer missing data"}),
    }
}

/// Both agents start from the same compact market context, not each other's output.
pub fn prompt(context: &Context, extra: Option<&serde_json::Value>) -> String {
    let trends: Vec<_> = context
        .frames
        .iter()
        .map(|f| serde_json::json!([f.minutes, f.closed_bars, f.trend, f.rsi14]))
        .collect();
    let overview = serde_json::json!({
        "symbol":context.symbol, "price":context.price,
        "observed_ns":context.observed_ns, "frames_minutes_bars_trend_rsi":trends,
        "position":context.position, "position_mode":"hypothetical_paper",
        "fees":"unverified", "book_oi_candles":"unavailable",
        "tool_result":extra
    });
    format!(
        "You are an independent paper-trading research analyst. No order authority.          Use only supplied observations; never invent unavailable data or certainty.          Return exactly one JSON object, no markdown. Flat actions: long, short, wait.          Open actions: hold, exit, adjust_stop, adjust_target. Long/short require          entry, stop, target; adjust_stop only stop; adjust_target only target;          otherwise all levels null. Price levels are absolute. Never widen stops.          Prefer wait/hold if evidence is weak. Reason <=512 bytes.          Format: {{\"kind\":\"decision\",\"proposal\":{{\"action\":\"wait\",         \"entry\":null,\"stop\":null,\"target\":null,\"reason\":\"example\"}}}}.          {} Context: {}",
        if extra.is_none() {
            "You may instead request one read-only tool: {\"kind\":\"tool\",\"tool\":{\"name\":\"get_indicators\",\"minutes\":15}}. Other available tools: get_market, get_position. No second tool."
        } else {
            "Tool budget exhausted; return a decision now."
        },
        overview
    )
}

#[cfg(feature = "ai-rig")]
mod hosted {
    use super::*;
    use crate::{
        ai::{Selection, decision_call},
        market,
        memory::{Memory, Status},
        quota::{Ledger, Policy, Result},
    };
    use std::{
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };

    const MAX_ANALYSIS_NS: u64 = 120_000_000_000;
    const MAX_PRICE_DRIFT: f64 = 0.002;

    #[derive(Debug, Serialize)]
    pub struct Report {
        decision_id: i64,
        symbol: String,
        primary_provider: crate::ai::Provider,
        primary_model: &'static str,
        verifier_provider: crate::ai::Provider,
        verifier_model: &'static str,
        status: &'static str,
        observed_ns: u64,
        proposal: Option<Proposal>,
        executable: bool,
    }

    fn now_ns() -> Result<u64> {
        Ok(u64::try_from(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        )?)
    }

    fn read_context(dir: &Path, symbol: &str, paper: bool) -> Result<(Context, Option<i64>)> {
        if !matches!(symbol, "BTCUSD" | "ETHUSD") {
            return Err("unsupported symbol".into());
        }
        let s = market::read_snapshot(dir.join(format!("market-{symbol}.json")))
            .ok_or("market snapshot unavailable")?;
        if !market::validated(&s, symbol, now_ns()?) {
            return Err("market snapshot stale or invalid".into());
        }
        let frames = s
            .frames
            .into_iter()
            .map(|f| Indicators {
                minutes: f.minutes,
                closed_bars: f.closed_bars,
                ema20: f.ema20,
                ema50: f.ema50,
                rsi14: f.rsi14,
                atr14: f.atr14,
                trend: f
                    .trend
                    .filter(|s| matches!(s.as_str(), "bullish" | "bearish" | "flat")),
            })
            .collect();
        let (position, owner) = if paper {
            let account = crate::replay::paper_account(dir, symbol, now_ns()?)?;
            match account.position {
                Some(p) if p.opened_ns <= s.generated_ns => (
                    Position::Open {
                        side: p.side,
                        entry: p.entry,
                        stop: p.stop,
                        target: p.target,
                    },
                    Some(p.decision_id),
                ),
                Some(_) => return Err("paper position newer than market observation".into()),
                None => (Position::Flat, None),
            }
        } else {
            (Position::Flat, None)
        };
        Ok((
            Context {
                symbol: s.symbol,
                source: s.source,
                observed_ns: s.generated_ns,
                price: s.price.ok_or("missing price")?,
                frames,
                position,
            },
            owner,
        ))
    }

    async fn analyze(
        context: &Context,
        policy: &Policy,
        ledger: &mut Ledger,
        candidates: &[Selection],
        history: &crate::memory::History,
    ) -> Result<(Selection, Proposal)> {
        let (selection, text) = decision_call(
            policy,
            ledger,
            candidates,
            &memory_prompt(context, None, history)?,
            priority(context),
        )
        .await?;
        let proposal = match parse_turn(&text)? {
            Turn::Decision { proposal } => proposal,
            Turn::Tool { tool } => {
                let extra = tool_result(context, &tool);
                let (_, text) = decision_call(
                    policy,
                    ledger,
                    &[selection],
                    &memory_prompt(context, Some(&extra), history)?,
                    priority(context),
                )
                .await?;
                match parse_turn(&text)? {
                    Turn::Decision { proposal } => proposal,
                    Turn::Tool { .. } => return Err("tool budget exhausted".into()),
                }
            }
        };
        if !validate(context, &proposal) {
            return Err("invalid proposal".into());
        }
        Ok((selection, proposal))
    }

    fn priority(context: &Context) -> crate::quota::Priority {
        if matches!(context.position, Position::Open { .. }) {
            crate::quota::Priority::PositionReview
        } else {
            crate::quota::Priority::Routine
        }
    }

    fn memory_prompt(
        context: &Context,
        extra: Option<&serde_json::Value>,
        history: &crate::memory::History,
    ) -> Result<String> {
        Ok(format!(
            "{} Prior decision counts (descriptive only, not evidence of profitability): {}",
            prompt(context, extra),
            serde_json::to_string(history)?
        ))
    }

    /// One-shot manual paper research. Never called by the running monitor.
    pub async fn run(symbol: &str) -> Result<Report> {
        run_inner(symbol, false).await
    }

    /// Only simulated positions from the local paper worker; no exchange authority.
    pub async fn run_paper(symbol: &str) -> Result<Report> {
        if std::env::var("AI_AUTO_DISPATCH").as_deref() != Ok("true") {
            return Err("automatic paper analysis disabled".into());
        }
        run_inner(symbol, true).await
    }

    async fn run_inner(symbol: &str, paper: bool) -> Result<Report> {
        let config = crate::config::Config::from_env()?;
        crate::ai::authorize(
            std::env::var("AI_DECISION_ENABLED").ok().as_deref(),
            std::env::var("AI_FREE_TIER_CONFIRMED").ok().as_deref(),
            std::env::var("AI_PAID_FALLBACK").ok().as_deref(),
        )?;
        let policy_file = std::env::var("AI_QUOTA_FILE").map_err(|_| "quota policy required")?;
        let policy = Policy::load(Path::new(&policy_file))?;
        let (context, owner) = read_context(&config.state_dir, symbol, paper)?;
        let mut ledger = Ledger::open(&config.state_dir.join("ai-quota.sqlite3"))?;
        let candidates = policy.candidates();
        if !candidates
            .iter()
            .any(|a| candidates.iter().any(|b| a.provider() != b.provider()))
        {
            return Err("independent provider required".into());
        }
        let memory = Memory::open(&config.state_dir.join("ai-memory.sqlite3"))?;
        let history = memory.history(&context.symbol, context.observed_ns)?;
        let id = memory.begin(&context, now_ns()?)?;
        let result: Result<Report> = async {
            let (primary, proposal) =
                analyze(&context, &policy, &mut ledger, &candidates, &history).await?;
            memory.record(id, 1, primary, &proposal, now_ns()?)?;
            let independent: Vec<_> = candidates
                .into_iter()
                .filter(|s| s.provider() != primary.provider())
                .collect();
            if independent.is_empty() {
                return Err("independent provider required".into());
            }
            let (verifier, other) =
                analyze(&context, &policy, &mut ledger, &independent, &history).await?;
            memory.record(id, 2, verifier, &other, now_ns()?)?;
            let (current, current_owner) = read_context(&config.state_dir, symbol, paper)?;
            let fresh = current_owner == owner
                && current.position == context.position
                && current.source == context.source
                && current.observed_ns >= context.observed_ns
                && now_ns()?
                    .checked_sub(context.observed_ns)
                    .is_some_and(|age| age <= MAX_ANALYSIS_NS)
                && near(current.price, context.price, context.price, MAX_PRICE_DRIFT);
            let agreed = fresh && consensus(&context, &proposal, &other);
            let status = if !fresh {
                Status::Stale
            } else if agreed {
                Status::Agreement
            } else {
                Status::Disagreement
            };
            memory.finish(id, status, now_ns()?)?;
            Ok(Report {
                decision_id: id,
                symbol: context.symbol,
                primary_provider: primary.provider(),
                primary_model: primary.model(),
                verifier_provider: verifier.provider(),
                verifier_model: verifier.model(),
                status: status.as_str(),
                observed_ns: context.observed_ns,
                proposal: agreed.then_some(proposal),
                executable: false,
            })
        }
        .await;
        if result.is_err() {
            memory.finish(id, Status::Failed, now_ns()?)?;
        }
        result
    }
}

#[cfg(feature = "ai-rig")]
pub use hosted::{run, run_paper};

#[cfg(test)]
mod tests {
    use super::*;

    fn context(position: Position) -> Context {
        Context {
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            observed_ns: 100,
            price: 100.0,
            frames: vec![Indicators {
                minutes: 15,
                closed_bars: 20,
                ema20: Some(99.0),
                ema50: None,
                rsi14: Some(55.0),
                atr14: Some(1.0),
                trend: None,
            }],
            position,
        }
    }

    fn proposal(
        action: Action,
        entry: Option<f64>,
        stop: Option<f64>,
        target: Option<f64>,
    ) -> Proposal {
        Proposal {
            action,
            entry,
            stop,
            target,
            reason: "test".into(),
        }
    }

    #[test]
    fn strict_json_and_tool_bounds() {
        assert!(matches!(
            parse_turn(r#"{"kind":"tool","tool":{"name":"get_indicators","minutes":15}}"#).unwrap(),
            Turn::Tool { .. }
        ));
        assert!(parse_turn(r#"{"kind":"tool","tool":{"name":"place_order"}}"#).is_err());
        assert!(
            parse_turn(r#"{"kind":"tool","tool":{"name":"get_market","secret":true}}"#).is_err()
        );
        assert!(parse_turn("not JSON").is_err());
        assert!(parse_turn(&" ".repeat(4097)).is_err());
        let c = context(Position::Flat);
        assert_eq!(
            tool_result(&c, &Tool::GetIndicators { minutes: 15 })["ema50"],
            serde_json::Value::Null
        );
        assert_eq!(
            tool_result(&c, &Tool::GetOrderbook {})["status"],
            "unavailable"
        );
        assert_eq!(
            tool_result(&c, &Tool::GetIndicators { minutes: 2 })["status"],
            "unsupported_timeframe"
        );
    }

    #[test]
    fn validates_dynamic_entry_and_rejects_disagreement() {
        let c = context(Position::Flat);
        let long = proposal(Action::Long, Some(100.0), Some(98.0), Some(104.0));
        let short = proposal(Action::Short, Some(100.0), Some(102.0), Some(96.0));
        assert!(validate(&c, &long));
        assert!(validate(&c, &short));
        assert!(consensus(&c, &long, &long));
        assert!(!consensus(&c, &long, &short));
        assert!(!consensus(
            &c,
            &long,
            &proposal(Action::Long, Some(100.0), Some(97.0), Some(104.0))
        ));
        assert!(!validate(
            &c,
            &proposal(Action::Long, Some(100.0), Some(101.0), Some(104.0))
        ));
        assert!(!validate(
            &c,
            &proposal(Action::Long, Some(f64::NAN), Some(98.0), Some(104.0))
        ));
        assert!(!validate(&c, &proposal(Action::Exit, None, None, None)));
        assert!(validate(&c, &proposal(Action::Wait, None, None, None)));
    }

    #[test]
    fn position_actions_are_bounded_and_cannot_widen_stop() {
        let c = context(Position::Open {
            side: Side::Long,
            entry: 98.0,
            stop: 96.0,
            target: 104.0,
        });
        assert!(validate(&c, &proposal(Action::Hold, None, None, None)));
        assert!(validate(&c, &proposal(Action::Exit, None, None, None)));
        assert!(validate(
            &c,
            &proposal(Action::AdjustStop, None, Some(97.0), None)
        ));
        assert!(!validate(
            &c,
            &proposal(Action::AdjustStop, None, Some(95.0), None)
        ));
        assert!(!validate(
            &c,
            &proposal(Action::AdjustStop, None, Some(101.0), None)
        ));
        assert!(validate(
            &c,
            &proposal(Action::AdjustTarget, None, None, Some(105.0))
        ));
        assert!(!validate(
            &c,
            &proposal(Action::Short, Some(100.0), Some(102.0), Some(96.0))
        ));
    }
}
