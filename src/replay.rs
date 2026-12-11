//! Common replay / streaming paper runner. Explicit quotes, no exchange orders.
use crate::{
    memory::Memory,
    quota::Result,
    risk::{Account, ClosedTrade, Policy, Quote},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{io::BufRead, path::Path, time::Duration};

const NS: u64 = 1_000_000_000;
const MAX_LINE: u64 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Replay,
    Paper,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub mode: Mode,
    pub symbol: String,
    pub max_gap_seconds: u64,
    pub policy: Policy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub quote: Quote,
    /// False at source restart, sequence failure, reconnect or unknown continuity.
    pub continuous: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub quotes: u64,
    pub gaps: u64,
    pub gaps_with_position: u64,
    pub first_ns: Option<u64>,
    pub recovery_ns: u64,
    pub memory_errors: u64,
    pub last_ns: u64,
    pub realized_net_usd: f64,
    pub fees_usd: f64,
    pub funding_estimate_usd: f64,
    pub gross_wins: f64,
    pub gross_losses: f64,
    pub max_equity_drawdown: f64,
    pub equity: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub status: String,
    pub stats: Stats,
    pub account: Account,
    pub closed: Option<ClosedTrade>,
    pub observed_continuity: bool,
    pub simulated: bool,
}

pub struct Runner {
    conn: Connection,
    settings: Settings,
}

impl Runner {
    pub fn open(path: &Path, settings: Settings) -> Result<Self> {
        if !matches!(settings.symbol.as_str(), "BTCUSD" | "ETHUSD")
            || !(1..=60).contains(&settings.max_gap_seconds)
            || !settings.policy.valid()
        {
            return Err("invalid stream settings".into());
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS stream_state (
                id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL,
                account TEXT NOT NULL, stats TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS stream_used(id INTEGER PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS stream_trade(
                id INTEGER PRIMARY KEY, closed_ns INTEGER NOT NULL,
                reason TEXT NOT NULL, trade_json TEXT NOT NULL
             );",
        )?;
        let saved: Option<String> = conn
            .query_row("SELECT settings FROM stream_state WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(saved) = saved {
            if serde_json::from_str::<Settings>(&saved)? != settings {
                return Err("stream settings immutable".into());
            }
        } else {
            let stats = Stats {
                equity: settings.policy.initial_equity,
                ..Stats::default()
            };
            conn.execute(
                "INSERT INTO stream_state VALUES (1,?1,?2,?3)",
                params![
                    serde_json::to_string(&settings)?,
                    serde_json::to_string(&Account::new(&settings.policy))?,
                    serde_json::to_string(&stats)?
                ],
            )?;
        }
        Ok(Self { conn, settings })
    }

    pub fn summary(&self) -> Result<Report> {
        let (account, stats) = read_state(&self.conn)?;
        Ok(report("summary", account, stats, None))
    }

    pub fn apply(&mut self, input: &Input, memory: &Memory, now: Option<u64>) -> Result<Report> {
        let q = &input.quote;
        let settings = &self.settings;
        if !q.valid() || q.symbol != settings.symbol {
            return Err("invalid stream quote or symbol".into());
        }
        match (settings.mode, now) {
            (Mode::Replay, None) => {}
            (Mode::Paper, Some(now))
                if now
                    .checked_sub(q.observed_ns)
                    .is_some_and(|age| age <= 5 * NS) => {}
            _ => return Err("wrong clock mode, stale or future quote".into()),
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (mut account, mut stats) = read_state(&tx)?;
        if q.observed_ns <= stats.last_ns {
            return Err("non-monotonic stream timestamp".into());
        }
        let gap = stats.quotes > 0
            && (!input.continuous || q.observed_ns - stats.last_ns > settings.max_gap_seconds * NS);
        if gap {
            stats.recovery_ns = q.observed_ns;
            stats.gaps += 1;
            if account.position.is_some() {
                stats.gaps_with_position += 1;
            }
        }
        // Never open a position on an unanchored/recovery observation.
        let id = if gap || stats.quotes == 0 || !input.continuous {
            None
        } else if settings.mode == Mode::Paper {
            // Live paper takes decisions only from memory, not untrusted stream IDs.
            match memory.latest_decision(&q.symbol, q.observed_ns) {
                Ok(id) => id,
                Err(_) => {
                    stats.memory_errors += 1;
                    None
                }
            }
        } else {
            // Replay may reference recorded decisions only, not current AI inference.
            q.decision_id
        };
        let mut owned = None;
        if let Some(id) = id {
            let used: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM stream_used WHERE id=?1)",
                [id],
                |r| r.get(0),
            )?;
            if !used {
                match memory.accepted(id) {
                    Ok((c, proposal, completed))
                        if completed < q.observed_ns && c.symbol == q.symbol =>
                    {
                        if c.observed_ns >= stats.recovery_ns {
                            owned = Some((id, c, proposal, completed));
                        }
                    }
                    _ if settings.mode == Mode::Paper => {
                        stats.memory_errors += 1;
                    }
                    _ => return Err("invalid, future or wrong-symbol replay decision".into()),
                }
            }
        }
        let agreement = owned.as_ref().map(|(id, c, p, t)| (*id, c, p, *t));
        let (status, closed) = account.step(&settings.policy, q, agreement)?;
        if let Some((id, _, _, _)) = owned {
            tx.execute("INSERT INTO stream_used VALUES (?1)", [id])?;
        }
        stats.first_ns.get_or_insert(q.observed_ns);
        stats.last_ns = q.observed_ns;
        stats.quotes += 1;
        stats.equity = account.equity(q, &settings.policy);
        account.peak = account.peak.max(stats.equity);
        stats.max_equity_drawdown = stats
            .max_equity_drawdown
            .max((1.0 - stats.equity / account.peak).max(0.0));
        if let Some(trade) = &closed {
            stats.realized_net_usd += trade.net_usd;
            stats.fees_usd += trade.fees_usd;
            stats.funding_estimate_usd += trade.funding_cost_usd;
            stats.gross_wins += trade.net_usd.max(0.0);
            stats.gross_losses += (-trade.net_usd).max(0.0);
            tx.execute(
                "INSERT INTO stream_trade VALUES (?1,?2,?3,?4)",
                params![
                    trade.decision_id,
                    trade.closed_ns,
                    status,
                    serde_json::to_string(trade)?
                ],
            )?;
        }
        tx.execute(
            "UPDATE stream_state SET account=?1, stats=?2 WHERE id=1",
            params![
                serde_json::to_string(&account)?,
                serde_json::to_string(&stats)?
            ],
        )?;
        tx.commit()?;
        Ok(report(status, account, stats, closed))
    }
}

/// Read a fresh, committed paper account, never create an absent database.
pub fn paper_account(dir: &Path, symbol: &str, now: u64) -> Result<Account> {
    let name = match symbol {
        "BTCUSD" => "paper-btc.sqlite3",
        "ETHUSD" => "paper-eth.sqlite3",
        _ => return Err("unsupported paper symbol".into()),
    };
    let conn =
        Connection::open_with_flags(dir.join(name), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_millis(100))?;
    let settings: String =
        conn.query_row("SELECT settings FROM stream_state WHERE id=1", [], |r| {
            r.get(0)
        })?;
    let settings: Settings = serde_json::from_str(&settings)?;
    let (account, stats) = read_state(&conn)?;
    if settings.mode != Mode::Paper
        || settings.symbol != symbol
        || !settings.policy.valid()
        || stats.last_ns == 0
        || account.last_ns != stats.last_ns
        || !now
            .checked_sub(stats.last_ns)
            .is_some_and(|age| age <= 5 * NS)
        || account
            .position
            .as_ref()
            .is_some_and(|p| p.symbol != symbol || p.opened_ns > stats.last_ns)
    {
        return Err("paper position context unavailable or stale".into());
    }
    Ok(account)
}

fn read_state(conn: &Connection) -> Result<(Account, Stats)> {
    let (account, stats): (String, String) = conn.query_row(
        "SELECT account,stats FROM stream_state WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((
        serde_json::from_str(&account)?,
        serde_json::from_str(&stats)?,
    ))
}

fn report(status: &str, account: Account, stats: Stats, closed: Option<ClosedTrade>) -> Report {
    Report {
        status: status.into(),
        // This is observed stream continuity only, not certification of full exchange capture.
        observed_continuity: stats.quotes > 1 && stats.gaps == 0,
        stats,
        account,
        closed,
        simulated: true,
    }
}

/// Require newline-terminated bounded JSONL. Do not silently accept truncated records.
pub fn read_input(reader: &mut impl BufRead) -> Result<Option<Input>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let n = reader.take(MAX_LINE + 1).read_until(b'\n', &mut bytes)?;
    if n == 0 {
        return Ok(None);
    }
    if n as u64 > MAX_LINE || !bytes.ends_with(b"\n") {
        return Err("oversized or incomplete quote record".into());
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ai::Selection,
        decision::{Action, Context, Position, Proposal},
        memory::Status,
    };

    fn settings(mode: Mode) -> Settings {
        Settings {
            mode,
            symbol: "BTCUSD".into(),
            max_gap_seconds: 5,
            policy: Policy {
                initial_equity: 100.0,
                leverage: 2.0,
                risk_fraction: 0.02,
                daily_loss_fraction: 0.05,
                max_drawdown_fraction: 0.1,
                fee_per_side: 0.00059,
                slippage_fraction: 0.0,
                funding_buffer_fraction: 0.0001,
                max_spread_fraction: 0.001,
                min_net_rr: 1.2,
                max_trades_day: 3,
                max_hold_seconds: 3600,
                btc_quantity_step: 0.001,
                eth_quantity_step: 0.01,
            },
        }
    }

    fn memory() -> (Memory, i64) {
        let m = Memory::open(Path::new(":memory:")).unwrap();
        let id = record(&m, 100);
        (m, id)
    }

    fn record(m: &Memory, t: u64) -> i64 {
        let c = Context {
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            observed_ns: t * NS,
            price: 100.0,
            frames: Vec::new(),
            position: Position::Flat,
        };
        let p = Proposal {
            action: Action::Long,
            entry: Some(100.05),
            stop: Some(99.0),
            target: Some(103.0),
            reason: "fixture".into(),
        };
        let id = m.begin(&c, t * NS).unwrap();
        m.record(
            id,
            1,
            Selection::parse("groq", "openai/gpt-oss-20b").unwrap(),
            &p,
            (t + 1) * NS,
        )
        .unwrap();
        m.record(
            id,
            2,
            Selection::parse("openrouter", "openrouter/free").unwrap(),
            &p,
            (t + 1) * NS,
        )
        .unwrap();
        m.finish(id, Status::Agreement, (t + 1) * NS).unwrap();
        id
    }

    fn input(t: u64, bid: f64, decision_id: Option<i64>, continuous: bool) -> Input {
        Input {
            quote: Quote {
                symbol: "BTCUSD".into(),
                observed_ns: t * NS,
                bid,
                ask: bid + 0.05,
                decision_id,
            },
            continuous,
        }
    }

    #[test]
    fn replay_causal_costs_and_gap_protection() {
        let (m, id) = memory();
        let mut r = Runner::open(Path::new(":memory:"), settings(Mode::Replay)).unwrap();
        r.apply(&input(100, 100.0, None, false), &m, None).unwrap();
        assert!(
            r.apply(&input(101, 100.0, Some(id), true), &m, None)
                .is_err()
        );
        assert_eq!(r.summary().unwrap().stats.quotes, 1);
        let opened = r
            .apply(&input(102, 100.0, Some(id), true), &m, None)
            .unwrap();
        assert_eq!(opened.status, "paper_open");
        let closed = r.apply(&input(110, 98.5, None, false), &m, None).unwrap();
        assert_eq!(closed.closed.unwrap().exit_fill, 98.5);
        assert_eq!(closed.stats.gaps_with_position, 1);
        assert!(!closed.observed_continuity);
        assert!(closed.stats.realized_net_usd < 0.0 && closed.stats.fees_usd > 0.0);
        assert!(closed.stats.max_equity_drawdown > 0.0);
        assert!(r.apply(&input(110, 100.0, None, true), &m, None).is_err());
        assert!(
            r.apply(&input(111, 100.0, Some(id), true), &m, None)
                .unwrap()
                .account
                .position
                .is_none()
        );
    }

    #[test]
    fn paper_stale_future_and_recovery_quotes() {
        let (m, id) = memory();
        let mut r = Runner::open(Path::new(":memory:"), settings(Mode::Paper)).unwrap();
        assert!(
            r.apply(&input(100, 100.0, None, false), &m, Some(106 * NS))
                .is_err()
        );
        assert!(
            r.apply(&input(100, 100.0, None, false), &m, Some(99 * NS))
                .is_err()
        );
        r.apply(&input(100, 100.0, None, false), &m, Some(100 * NS))
            .unwrap();
        let gap = r
            .apply(&input(107, 100.0, Some(id), true), &m, Some(107 * NS))
            .unwrap();
        assert!(gap.account.position.is_none());
        let old = r
            .apply(&input(108, 100.0, None, true), &m, Some(108 * NS))
            .unwrap();
        assert!(old.account.position.is_none());
        record(&m, 108);
        let opened = r
            .apply(&input(110, 100.0, None, true), &m, Some(110 * NS))
            .unwrap();
        assert_eq!(opened.status, "paper_open");
        let closed = r
            .apply(&input(111, 103.0, None, true), &m, Some(111 * NS))
            .unwrap();
        assert!(closed.stats.realized_net_usd > 0.0);
    }

    #[test]
    fn bounded_jsonl_and_restart() {
        let q = input(100, 100.0, None, false);
        let mut bytes = serde_json::to_vec(&q).unwrap();
        assert!(read_input(&mut bytes.as_slice()).is_err());
        bytes.push(b'\n');
        assert_eq!(
            read_input(&mut bytes.as_slice())
                .unwrap()
                .unwrap()
                .quote
                .observed_ns,
            100 * NS
        );
        assert!(read_input(&mut [b'x'; 9000].as_slice()).is_err());
        let path = std::env::temp_dir().join(format!(
            "m8-restart-{}-{}.db",
            std::process::id(),
            crate::memory::clock_ns().unwrap()
        ));
        let (m, id) = memory();
        {
            let mut r = Runner::open(&path, settings(Mode::Replay)).unwrap();
            r.apply(&q, &m, None).unwrap();
            r.apply(&input(102, 100.0, Some(id), true), &m, None)
                .unwrap();
        }
        {
            let mut r = Runner::open(&path, settings(Mode::Replay)).unwrap();
            assert!(r.summary().unwrap().account.position.is_some());
            assert!(r.apply(&q, &m, None).is_err());
            r.apply(&input(103, 103.0, None, true), &m, None).unwrap();
            assert_eq!(r.summary().unwrap().account.wins, 1);
        }
        std::fs::remove_file(path).unwrap();
    }
}
