//! Local dry-run event detection. Emits analysis candidates, never orders or API calls.
use crate::{market, quota};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{path::Path, time::Duration};

const NS: u64 = 1_000_000_000;
const COOLDOWN: i64 = 60;
const ROUTINE: i64 = 900;
const POSITION: i64 = 300;
const MOVE_FRACTION: f64 = 0.0025;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Initial,
    Routine,
    PositionReview,
    PriceMovement,
    TrendChange,
    RsiCross,
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub symbol: String,
    pub source: String,
    pub price: f64,
    pub trend: Option<String>,
    pub rsi: Option<f64>,
    pub closed_bar_ns: Option<u64>,
    pub observed_ns: u64,
}

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub symbol: String,
    pub reason: Reason,
    pub observed_ns: u64,
    pub position_review: bool,
}

pub struct Monitor {
    conn: Connection,
}

impl Monitor {
    pub fn open(path: &Path) -> quota::Result<Self> {
        Self::new(Connection::open(path)?)
    }

    fn new(conn: Connection) -> quota::Result<Self> {
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS trigger_anchor (
                symbol TEXT PRIMARY KEY, source TEXT NOT NULL,
                emitted INTEGER NOT NULL, price REAL NOT NULL,
                trend TEXT, rsi REAL, bar_ns INTEGER, observed_ns INTEGER NOT NULL
            );",
        )?;
        Ok(Self { conn })
    }

    /// Each emitted candidate advances the persisted anchor. Repeated snapshots are
    /// ignored. Position state is supplied by a future position engine, never inferred.
    pub fn evaluate(
        &mut self,
        obs: &Observation,
        now: i64,
        position_open: bool,
    ) -> quota::Result<Option<Candidate>> {
        let now_ns = u64::try_from(now)?.saturating_mul(NS);
        let source_ok = match obs.symbol.as_str() {
            "BTCUSD" => matches!(obs.source.as_str(), "delta" | "delta_backup"),
            "ETHUSD" => matches!(obs.source.as_str(), "eth_delta" | "eth_delta_backup"),
            _ => false,
        };
        if !source_ok
            || !obs.price.is_finite()
            || obs.price <= 0.0
            || obs.observed_ns == 0
            || obs.observed_ns > now_ns
            || now_ns - obs.observed_ns > 10 * NS
            || obs.rsi.is_some_and(|r| !(0.0..=100.0).contains(&r))
            || obs.closed_bar_ns.is_some_and(|t| t > obs.observed_ns)
        {
            return Ok(None);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous = tx
            .query_row(
                "SELECT source,emitted,price,trend,rsi,bar_ns,observed_ns
                 FROM trigger_anchor WHERE symbol=?1",
                [&obs.symbol],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<f64>>(4)?,
                        r.get::<_, Option<u64>>(5)?,
                        r.get::<_, u64>(6)?,
                    ))
                },
            )
            .optional()?;
        let reason = match previous {
            None => Some(Reason::Initial),
            Some((source, emitted, price, trend, rsi, bar_ns, last_obs)) => {
                if now < emitted || obs.observed_ns <= last_obs || now - emitted < COOLDOWN {
                    None
                } else if position_open && now - emitted >= POSITION {
                    Some(Reason::PositionReview)
                } else if source != obs.source {
                    Some(Reason::Initial)
                } else if (obs.price / price - 1.0).abs() >= MOVE_FRACTION {
                    Some(Reason::PriceMovement)
                } else if obs.closed_bar_ns > bar_ns
                    && trend.is_some()
                    && obs.trend.is_some()
                    && obs.trend != trend
                {
                    Some(Reason::TrendChange)
                } else if obs.closed_bar_ns > bar_ns && crosses(rsi, obs.rsi) {
                    Some(Reason::RsiCross)
                } else if now - emitted >= ROUTINE {
                    Some(Reason::Routine)
                } else {
                    None
                }
            }
        };
        if let Some(reason) = reason {
            tx.execute(
                "INSERT INTO trigger_anchor VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(symbol) DO UPDATE SET source=excluded.source,
                 emitted=excluded.emitted,price=excluded.price,trend=excluded.trend,
                 rsi=excluded.rsi,bar_ns=excluded.bar_ns,observed_ns=excluded.observed_ns",
                params![
                    obs.symbol,
                    obs.source,
                    now,
                    obs.price,
                    obs.trend,
                    obs.rsi,
                    obs.closed_bar_ns,
                    obs.observed_ns
                ],
            )?;
            tx.commit()?;
            Ok(Some(Candidate {
                symbol: obs.symbol.clone(),
                reason,
                observed_ns: obs.observed_ns,
                position_review: position_open,
            }))
        } else {
            tx.commit()?;
            Ok(None)
        }
    }
}

fn crosses(old: Option<f64>, new: Option<f64>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) => {
            (a < 30.0 && b >= 30.0)
                || (a > 70.0 && b <= 70.0)
                || (a >= 30.0 && b < 30.0)
                || (a <= 70.0 && b > 70.0)
        }
        _ => false,
    }
}

pub fn scan(dir: &Path) -> quota::Result<Vec<Candidate>> {
    scan_inner(dir, None)
}

/// Uses a separate persistent anchor from the dry-run monitor.
pub fn scan_paper(dir: &Path, symbol: &str) -> quota::Result<Vec<Candidate>> {
    if !matches!(symbol, "BTCUSD" | "ETHUSD") {
        return Err("unsupported paper symbol".into());
    }
    scan_inner(dir, Some(symbol))
}

fn scan_inner(dir: &Path, paper: Option<&str>) -> quota::Result<Vec<Candidate>> {
    let now_ns = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos(),
    )?;
    // Round up to avoid rejecting snapshots produced inside the current second.
    let now = i64::try_from(now_ns.div_ceil(NS))?;
    let mut monitor = Monitor::open(&dir.join(if paper.is_some() {
        "ai-auto-triggers.sqlite3"
    } else {
        "ai-triggers.sqlite3"
    }))?;
    let mut result = Vec::new();
    for symbol in ["BTCUSD", "ETHUSD"] {
        if paper.is_some_and(|s| s != symbol) {
            continue;
        }
        let Some(s) = market::read_snapshot(dir.join(format!("market-{symbol}.json"))) else {
            continue;
        };
        if !market::validated(&s, symbol, now_ns) {
            continue;
        }
        let Some(price) = s.price else { continue };
        let f = &s.frames[2];
        let obs = Observation {
            symbol: s.symbol,
            source: s.source,
            price,
            trend: f.trend.clone(),
            rsi: f.rsi14,
            closed_bar_ns: f.last_close_ns,
            observed_ns: s.generated_ns,
        };
        let position_open = if paper.is_some() {
            let Ok(account) = crate::replay::paper_account(dir, symbol, crate::memory::clock_ns()?)
            else {
                continue;
            };
            if account.halted && account.position.is_none() {
                continue;
            }
            // Require indicator warmup for entries. Risk exits do not depend on AI.
            if account.position.is_none()
                && (f.ema20.is_none()
                    || f.ema50.is_none()
                    || f.rsi14.is_none()
                    || f.atr14.is_none())
            {
                continue;
            }
            account.position.is_some()
        } else {
            false
        };
        if let Some(candidate) = monitor.evaluate(&obs, now, position_open)? {
            result.push(candidate);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(now: i64, price: f64) -> Observation {
        Observation {
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            price,
            trend: Some("bullish".into()),
            rsi: Some(50.0),
            closed_bar_ns: Some(90_000 * NS),
            observed_ns: u64::try_from(now).unwrap() * NS,
        }
    }

    #[test]
    fn cooldown_movement_routine_and_stale() {
        let mut m = Monitor::new(Connection::open_in_memory().unwrap()).unwrap();
        let n = 100_000;
        assert_eq!(
            m.evaluate(&obs(n, 100.0), n, false)
                .unwrap()
                .unwrap()
                .reason,
            Reason::Initial
        );
        assert!(
            m.evaluate(&obs(n + 30, 101.0), n + 30, false)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            m.evaluate(&obs(n + 60, 101.0), n + 60, false)
                .unwrap()
                .unwrap()
                .reason,
            Reason::PriceMovement
        );
        assert!(
            m.evaluate(&obs(n + 60, 101.0), n + 61, false)
                .unwrap()
                .is_none()
        );
        assert!(
            m.evaluate(&obs(n + 60, 101.0), n + 80, false)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            m.evaluate(&obs(n + 960, 101.0), n + 960, false)
                .unwrap()
                .unwrap()
                .reason,
            Reason::Routine
        );
    }

    #[test]
    fn position_review_and_closed_bar_trigger() {
        let mut m = Monitor::new(Connection::open_in_memory().unwrap()).unwrap();
        let n = 100_000;
        m.evaluate(&obs(n, 100.0), n, false).unwrap();
        let mut next = obs(n + 60, 100.0);
        next.trend = Some("bearish".into());
        assert!(m.evaluate(&next, n + 60, false).unwrap().is_none());
        next.closed_bar_ns = Some(90_900 * NS);
        assert_eq!(
            m.evaluate(&next, n + 60, false).unwrap().unwrap().reason,
            Reason::TrendChange
        );
        assert_eq!(
            m.evaluate(&obs(n + 360, 100.0), n + 360, true)
                .unwrap()
                .unwrap()
                .reason,
            Reason::PositionReview
        );
    }
}
