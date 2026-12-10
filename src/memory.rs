//! Bounded local research memory. No raw prompts, credentials or automatic learning.
use crate::{
    ai::Selection,
    decision::{Context, Proposal, consensus, validate},
    quota::{Result, provider_name},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, time::Duration};

const MAX_CONTEXT: usize = 16_384;
const NS_DAY: u64 = 86_400_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Agreement,
    Disagreement,
    Stale,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agreement => "agreement",
            Self::Disagreement => "disagreement",
            Self::Stale => "stale_analysis",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct History {
    pub days: u8,
    pub completed: i64,
    pub agreements: i64,
    pub disagreements: i64,
    pub stale: i64,
    pub failed: i64,
    pub accepted_longs: i64,
    pub accepted_shorts: i64,
    pub accepted_waits: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaperOutcome {
    pub decision_id: i64,
    pub opened_ns: u64,
    pub closed_ns: u64,
    pub entry_fill: f64,
    pub exit_fill: f64,
    /// Base asset units, not lots or notional.
    pub quantity: f64,
    /// Total round-trip fees including tax, in quote USD.
    pub fees_usd: f64,
    /// Positive = paid funding; negative = received funding.
    pub funding_cost_usd: f64,
}

#[derive(Debug, Serialize)]
pub struct Metrics {
    pub trades: i64,
    pub wins: i64,
    pub losses: i64,
    pub breakeven: i64,
    pub net_usd: f64,
    pub fees_usd: f64,
    pub funding_cost_usd: f64,
    pub profit_factor: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Review {
    pub symbol: String,
    pub split_ns: u64,
    pub as_of_ns: u64,
    pub provenance: &'static str,
    pub earlier: Metrics,
    pub later: Metrics,
    pub excluded_boundary: i64,
    pub sample_minimum_met: bool,
    pub conclusion: &'static str,
    pub automatic_changes_allowed: bool,
}

pub struct Memory {
    conn: Connection,
}

fn symbol_ok(symbol: &str) -> bool {
    matches!(symbol, "BTCUSD" | "ETHUSD")
}

pub fn clock_ns() -> Result<u64> {
    Ok(u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos(),
    )?)
}

impl Memory {
    pub fn open(path: &Path) -> Result<Self> {
        Self::new(Connection::open(path)?)
    }

    /// Replay source is read-only; caller must supply an existing memory database.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(3))?;
        Ok(Self { conn })
    }

    pub(crate) fn latest_decision(&self, symbol: &str, before: u64) -> Result<Option<i64>> {
        // The latest completed analysis wins, even if rejected. Never fall back to
        // an earlier agreement after a newer rejection. No future decision access.
        let row: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id,status FROM memory_decision WHERE symbol=?1
             AND completed_ns<?2 AND observed_ns>=?3
             ORDER BY completed_ns DESC,id DESC LIMIT 1",
                params![symbol, before, before.saturating_sub(120_000_000_000)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row
            .filter(|(_, status)| status == "agreement")
            .map(|(id, _)| id))
    }

    fn new(conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS memory_decision (
                 id INTEGER PRIMARY KEY, symbol TEXT NOT NULL,
                 observed_ns INTEGER NOT NULL, started_ns INTEGER NOT NULL,
                 completed_ns INTEGER, context_json TEXT NOT NULL,
                 status TEXT NOT NULL CHECK(status IN
                 ('pending','agreement','disagreement','stale_analysis','failed')),
                 UNIQUE(symbol,observed_ns)
             );
             CREATE INDEX IF NOT EXISTS memory_time
                 ON memory_decision(symbol,completed_ns);
             CREATE TABLE IF NOT EXISTS memory_proposal (
                 decision_id INTEGER NOT NULL REFERENCES memory_decision(id),
                 role INTEGER NOT NULL CHECK(role IN (1,2)), provider TEXT NOT NULL,
                 model TEXT NOT NULL, action TEXT NOT NULL, proposal_json TEXT NOT NULL,
                 recorded_ns INTEGER NOT NULL, PRIMARY KEY(decision_id,role)
             );
             CREATE TABLE IF NOT EXISTS memory_outcome (
                 decision_id INTEGER PRIMARY KEY REFERENCES memory_decision(id),
                 opened_ns INTEGER NOT NULL, closed_ns INTEGER NOT NULL,
                 recorded_ns INTEGER NOT NULL, entry_fill REAL NOT NULL,
                 exit_fill REAL NOT NULL, quantity REAL NOT NULL,
                 fees_usd REAL NOT NULL, funding_cost_usd REAL NOT NULL,
                 net_usd REAL NOT NULL
             );",
        )?;
        Ok(Self { conn })
    }

    pub fn begin(&self, c: &Context, now: u64) -> Result<i64> {
        if !symbol_ok(&c.symbol) || c.observed_ns == 0 || c.observed_ns > now {
            return Err("invalid decision chronology or symbol".into());
        }
        let json = serde_json::to_string(c)?;
        if json.len() > MAX_CONTEXT {
            return Err("memory context too large".into());
        }
        self.conn.execute(
            "INSERT INTO memory_decision(symbol,observed_ns,started_ns,context_json,status)
             VALUES (?1,?2,?3,?4,'pending')",
            params![c.symbol, c.observed_ns, now, json],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn record(
        &self,
        id: i64,
        role: u8,
        selection: Selection,
        proposal: &Proposal,
        now: u64,
    ) -> Result<()> {
        let context = self.context(id)?;
        if !validate(&context, proposal) {
            return Err("invalid proposal for stored context".into());
        }
        let json = serde_json::to_string(proposal)?;
        if json.len() > 4096 || !matches!(role, 1 | 2) {
            return Err("invalid proposal record".into());
        }
        let action = serde_json::to_value(proposal.action)?;
        let action = action.as_str().ok_or("invalid action")?;
        let changed = self.conn.execute(
            "INSERT INTO memory_proposal
             SELECT id,?2,?3,?4,?5,?6,?7 FROM memory_decision
             WHERE id=?1 AND status='pending' AND started_ns<=?7
               AND (?2=1 OR EXISTS (
                 SELECT 1 FROM memory_proposal p WHERE p.decision_id=?1
                   AND p.role=1 AND p.provider<>?3 AND p.recorded_ns<=?7))",
            params![
                id,
                role,
                provider_name(selection.provider()),
                selection.model(),
                action,
                json,
                now
            ],
        )?;
        if changed != 1 {
            return Err("proposal record rejected".into());
        }
        Ok(())
    }

    fn context(&self, id: i64) -> Result<Context> {
        let json: String = self.conn.query_row(
            "SELECT context_json FROM memory_decision WHERE id=?1 AND status='pending'",
            [id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&json)?)
    }

    pub fn finish(&self, id: i64, status: Status, now: u64) -> Result<()> {
        if status == Status::Agreement {
            let context = self.context(id)?;
            let proposal = |role: u8| -> Result<Proposal> {
                let json: String = self.conn.query_row(
                    "SELECT proposal_json FROM memory_proposal WHERE decision_id=?1 AND role=?2",
                    params![id, role],
                    |r| r.get(0),
                )?;
                Ok(serde_json::from_str(&json)?)
            };
            if !consensus(&context, &proposal(1)?, &proposal(2)?) {
                return Err("stored proposals do not agree".into());
            }
        }
        let changed = self.conn.execute(
            "UPDATE memory_decision SET status=?2, completed_ns=?3
             WHERE id=?1 AND status='pending' AND started_ns<=?3
             AND NOT EXISTS (SELECT 1 FROM memory_proposal p
                 WHERE p.decision_id=?1 AND p.recorded_ns>?3)
             AND (?2='failed' OR 2=(SELECT COUNT(*) FROM memory_proposal p
                 WHERE p.decision_id=?1))",
            params![id, status.as_str(), now],
        )?;
        if changed != 1 {
            return Err("decision completion rejected".into());
        }
        Ok(())
    }

    /// Read an immutable, independently verified research proposal for paper simulation.
    pub(crate) fn accepted(&self, id: i64) -> Result<(Context, Proposal, u64)> {
        let (context, primary, verifier, completed): (String, String, String, u64) =
            self.conn.query_row(
                "SELECT d.context_json,a.proposal_json,b.proposal_json,d.completed_ns
                 FROM memory_decision d
                 JOIN memory_proposal a ON a.decision_id=d.id AND a.role=1
                 JOIN memory_proposal b ON b.decision_id=d.id AND b.role=2
                 WHERE d.id=?1 AND d.status='agreement' AND a.provider<>b.provider",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let context: Context = serde_json::from_str(&context)?;
        let primary: Proposal = serde_json::from_str(&primary)?;
        let verifier: Proposal = serde_json::from_str(&verifier)?;
        if !consensus(&context, &primary, &verifier) || completed < context.observed_ns {
            return Err("stored research agreement invalid".into());
        }
        Ok((context, primary, completed))
    }

    /// Only completed decisions strictly before the current observation.
    /// No model text or unverified outcome data is returned to the AI.
    pub fn history(&self, symbol: &str, cutoff: u64) -> Result<History> {
        if !symbol_ok(symbol) || cutoff == 0 {
            return Err("invalid history request".into());
        }
        Ok(self.conn.query_row(
            "SELECT COUNT(*),
                    COUNT(CASE WHEN d.status='agreement' THEN 1 END),
                    COUNT(CASE WHEN d.status='disagreement' THEN 1 END),
                    COUNT(CASE WHEN d.status='stale_analysis' THEN 1 END),
                    COUNT(CASE WHEN d.status='failed' THEN 1 END),
                    COUNT(CASE WHEN d.status='agreement' AND p.action='long' THEN 1 END),
                    COUNT(CASE WHEN d.status='agreement' AND p.action='short' THEN 1 END),
                    COUNT(CASE WHEN d.status='agreement' AND p.action='wait' THEN 1 END)
             FROM memory_decision d LEFT JOIN memory_proposal p
               ON p.decision_id=d.id AND p.role=1
             WHERE d.symbol=?1 AND d.completed_ns>=?2 AND d.completed_ns<?3",
            params![symbol, cutoff.saturating_sub(7 * NS_DAY), cutoff],
            |r| {
                Ok(History {
                    days: 7,
                    completed: r.get(0)?,
                    agreements: r.get(1)?,
                    disagreements: r.get(2)?,
                    stale: r.get(3)?,
                    failed: r.get(4)?,
                    accepted_longs: r.get(5)?,
                    accepted_shorts: r.get(6)?,
                    accepted_waits: r.get(7)?,
                })
            },
        )?)
    }

    /// Operator-supplied hypothetical paper fills, never exchange-confirmed trades.
    /// No fill simulation, inference or automatic strategy promotion.
    pub fn import_paper(&self, o: &PaperOutcome, now: u64) -> Result<f64> {
        if o.opened_ns >= o.closed_ns
            || o.closed_ns > now
            || ![o.entry_fill, o.exit_fill, o.quantity]
                .into_iter()
                .all(|v| v.is_finite() && v > 0.0 && v <= 1e9)
            || !o.fees_usd.is_finite()
            || !(0.0..=1e12).contains(&o.fees_usd)
            || !o.funding_cost_usd.is_finite()
            || o.funding_cost_usd.abs() > 1e12
        {
            return Err("invalid paper outcome".into());
        }
        let (completed, action): (u64, String) = self.conn.query_row(
            "SELECT d.completed_ns,p.action FROM memory_decision d
             JOIN memory_proposal p ON p.decision_id=d.id AND p.role=1
             WHERE d.id=?1 AND d.status='agreement' AND p.action IN ('long','short')",
            [o.decision_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if o.opened_ns < completed {
            return Err("paper fill predates completed decision".into());
        }
        let direction = if action == "long" { 1.0 } else { -1.0 };
        let net =
            direction * (o.exit_fill - o.entry_fill) * o.quantity - o.fees_usd - o.funding_cost_usd;
        if !net.is_finite() || net.abs() > 1e15 {
            return Err("invalid paper PNL".into());
        }
        self.conn.execute(
            "INSERT INTO memory_outcome VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                o.decision_id,
                o.opened_ns,
                o.closed_ns,
                now,
                o.entry_fill,
                o.exit_fill,
                o.quantity,
                o.fees_usd,
                o.funding_cost_usd,
                net
            ],
        )?;
        Ok(net)
    }

    fn metrics(&self, symbol: &str, split: u64, now: u64, later: bool) -> Result<Metrics> {
        let result = self.conn.query_row(
            "SELECT COUNT(*),COUNT(CASE WHEN o.net_usd>0 THEN 1 END),
             COUNT(CASE WHEN o.net_usd<0 THEN 1 END),
             COUNT(CASE WHEN o.net_usd=0 THEN 1 END),
             COALESCE(SUM(o.net_usd),0.0),COALESCE(SUM(o.fees_usd),0.0),
             COALESCE(SUM(o.funding_cost_usd),0.0),
             COALESCE(SUM(CASE WHEN o.net_usd>0 THEN o.net_usd ELSE 0.0 END),0.0),
             COALESCE(SUM(CASE WHEN o.net_usd<0 THEN -o.net_usd ELSE 0.0 END),0.0)
             FROM memory_outcome o JOIN memory_decision d ON d.id=o.decision_id
             WHERE d.symbol=?1 AND o.recorded_ns<=?3 AND o.closed_ns<=?3
             AND ((?4=0 AND o.closed_ns<?2) OR (?4=1 AND d.observed_ns>=?2))",
            params![symbol, split, now, later],
            |r| {
                let gains: f64 = r.get(7)?;
                let losses: f64 = r.get(8)?;
                Ok(Metrics {
                    trades: r.get(0)?,
                    wins: r.get(1)?,
                    losses: r.get(2)?,
                    breakeven: r.get(3)?,
                    net_usd: r.get(4)?,
                    fees_usd: r.get(5)?,
                    funding_cost_usd: r.get(6)?,
                    profit_factor: (losses > 0.0).then(|| gains / losses),
                })
            },
        )?;
        Ok(result)
    }

    pub fn review(&self, symbol: &str, split: u64, now: u64) -> Result<Review> {
        if !symbol_ok(symbol) || split == 0 || split >= now {
            return Err("invalid chronological review range".into());
        }
        let earlier = self.metrics(symbol, split, now, false)?;
        let later = self.metrics(symbol, split, now, true)?;
        let excluded_boundary = self.conn.query_row(
            "SELECT COUNT(*) FROM memory_outcome o
             JOIN memory_decision d ON d.id=o.decision_id
             WHERE d.symbol=?1 AND o.recorded_ns<=?3 AND o.closed_ns<=?3
               AND d.observed_ns<?2 AND o.closed_ns>=?2",
            params![symbol, split, now],
            |r| r.get(0),
        )?;
        let sample_minimum_met = earlier.trades >= 30 && later.trades >= 30;
        Ok(Review {
            symbol: symbol.into(),
            split_ns: split,
            as_of_ns: now,
            provenance: "operator_supplied_paper_unverified",
            earlier,
            later,
            excluded_boundary,
            sample_minimum_met,
            conclusion: if sample_minimum_met {
                "descriptive_only_independent_validation_required"
            } else {
                "insufficient_sample"
            },
            automatic_changes_allowed: false,
        })
    }
}

pub fn read_outcome(path: &Path) -> Result<PaperOutcome> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(4097)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err("outcome file too large".into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::{Action, Position};

    fn context(t: u64) -> Context {
        Context {
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            observed_ns: t,
            price: 100.0,
            frames: Vec::new(),
            position: Position::Flat,
        }
    }

    fn proposal(action: Action) -> Proposal {
        Proposal {
            action,
            entry: Some(100.0),
            stop: Some(if action == Action::Short { 102.0 } else { 98.0 }),
            target: Some(if action == Action::Short { 96.0 } else { 104.0 }),
            reason: "fixture".into(),
        }
    }

    fn accepted(m: &Memory, t: u64, action: Action) -> i64 {
        let id = m.begin(&context(t), t + 1).unwrap();
        let a = Selection::parse("groq", "openai/gpt-oss-20b").unwrap();
        let b = Selection::parse("openrouter", "openrouter/free").unwrap();
        m.record(id, 1, a, &proposal(action), t + 2).unwrap();
        m.record(id, 2, b, &proposal(action), t + 3).unwrap();
        m.finish(id, Status::Agreement, t + 4).unwrap();
        id
    }

    fn outcome(id: i64, opened: u64, closed: u64) -> PaperOutcome {
        PaperOutcome {
            decision_id: id,
            opened_ns: opened,
            closed_ns: closed,
            entry_fill: 100.0,
            exit_fill: 104.0,
            quantity: 2.0,
            fees_usd: 1.0,
            funding_cost_usd: 0.5,
        }
    }

    #[test]
    fn history_is_causal_and_duplicate_safe() {
        let m = Memory::new(Connection::open_in_memory().unwrap()).unwrap();
        let id = accepted(&m, 100, Action::Long);
        assert!(m.begin(&context(100), 110).is_err());
        assert!(m.finish(id, Status::Failed, 110).is_err());
        assert_eq!(m.history("BTCUSD", 104).unwrap().completed, 0);
        assert_eq!(m.history("BTCUSD", 105).unwrap().accepted_longs, 1);
        assert_eq!(m.history("ETHUSD", 105).unwrap().completed, 0);
        let pending = m.begin(&context(110), 111).unwrap();
        assert!(m.finish(pending, Status::Agreement, 112).is_err());
        m.finish(pending, Status::Failed, 112).unwrap();
        assert_eq!(m.history("BTCUSD", 113).unwrap().failed, 1);
    }

    #[test]
    fn outcomes_are_cost_adjusted_and_chronologically_split() {
        let m = Memory::new(Connection::open_in_memory().unwrap()).unwrap();
        let a = accepted(&m, 100, Action::Long);
        let b = accepted(&m, 200, Action::Long);
        let c = accepted(&m, 310, Action::Short);
        assert!(m.import_paper(&outcome(a, 103, 150), 500).is_err());
        assert_eq!(m.import_paper(&outcome(a, 105, 150), 500).unwrap(), 6.5);
        assert!(m.import_paper(&outcome(a, 105, 150), 500).is_err());
        m.import_paper(&outcome(b, 205, 320), 500).unwrap();
        assert_eq!(m.import_paper(&outcome(c, 315, 400), 500).unwrap(), -9.5);
        let report = m.review("BTCUSD", 300, 501).unwrap();
        assert_eq!(report.earlier.wins, 1);
        assert_eq!(report.later.losses, 1);
        assert_eq!(report.excluded_boundary, 1);
        assert_eq!(report.earlier.net_usd, 6.5);
        assert_eq!(report.later.net_usd, -9.5);
        assert!(!report.automatic_changes_allowed);
        assert!(!report.sample_minimum_met);
        assert_eq!(m.review("BTCUSD", 300, 499).unwrap().earlier.trades, 0);
    }

    #[test]
    fn independent_providers_and_rejected_outcomes() {
        let m = Memory::new(Connection::open_in_memory().unwrap()).unwrap();
        let id = m.begin(&context(100), 101).unwrap();
        let a = Selection::parse("groq", "openai/gpt-oss-20b").unwrap();
        let b = Selection::parse("groq", "openai/gpt-oss-120b").unwrap();
        m.record(id, 1, a, &proposal(Action::Long), 102).unwrap();
        assert!(m.record(id, 2, b, &proposal(Action::Long), 103).is_err());
        m.finish(id, Status::Failed, 104).unwrap();
        assert!(m.import_paper(&outcome(id, 105, 150), 200).is_err());
        let id = m.begin(&context(200), 201).unwrap();
        let independent = Selection::parse("openrouter", "openrouter/free").unwrap();
        m.record(id, 1, a, &proposal(Action::Long), 202).unwrap();
        m.record(id, 2, independent, &proposal(Action::Short), 203)
            .unwrap();
        assert!(m.finish(id, Status::Agreement, 204).is_err());
        m.finish(id, Status::Disagreement, 204).unwrap();
    }
}
