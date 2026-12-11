//! Deterministic, quote-driven paper simulation only. No exchange connections.
use crate::{
    decision::{Action, Context, Position, Proposal, Side, validate},
    memory::Memory,
    quota::Result,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, time::Duration};

const NS: u64 = 1_000_000_000;
const DAY: u64 = 86_400 * NS;
const TTL: u64 = 120 * NS;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub initial_equity: f64,
    pub leverage: f64,
    pub risk_fraction: f64,
    pub daily_loss_fraction: f64,
    pub max_drawdown_fraction: f64,
    pub fee_per_side: f64,
    pub slippage_fraction: f64,
    pub funding_buffer_fraction: f64,
    pub max_spread_fraction: f64,
    pub min_net_rr: f64,
    pub max_trades_day: u32,
    pub max_hold_seconds: u64,
    pub btc_quantity_step: f64,
    pub eth_quantity_step: f64,
}

fn price(v: f64) -> bool {
    v.is_finite() && (0.000001..=1e9).contains(&v)
}

impl Policy {
    pub fn valid(&self) -> bool {
        (1.0..=1e7).contains(&self.initial_equity)
            && (1.0..=10.0).contains(&self.leverage)
            && (0.0001..=0.05).contains(&self.risk_fraction)
            && (self.risk_fraction..=0.1).contains(&self.daily_loss_fraction)
            && (self.daily_loss_fraction..=0.3).contains(&self.max_drawdown_fraction)
            && (0.0..=0.01).contains(&self.fee_per_side)
            && (0.0..=0.01).contains(&self.slippage_fraction)
            && (0.0..=0.02).contains(&self.funding_buffer_fraction)
            && (0.0..=0.01).contains(&self.max_spread_fraction)
            && (1.0..=10.0).contains(&self.min_net_rr)
            && (1..=100).contains(&self.max_trades_day)
            && (60..=86_400).contains(&self.max_hold_seconds)
            && price(self.btc_quantity_step)
            && price(self.eth_quantity_step)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub symbol: String,
    pub observed_ns: u64,
    pub bid: f64,
    pub ask: f64,
    pub decision_id: Option<i64>,
}

impl Quote {
    pub(crate) fn valid(&self) -> bool {
        matches!(self.symbol.as_str(), "BTCUSD" | "ETHUSD")
            && self.observed_ns > 0
            && self.observed_ns <= i64::MAX as u64
            && price(self.bid)
            && price(self.ask)
            && self.ask >= self.bid
            && self.decision_id.is_none_or(|id| id > 0)
    }

    fn mid(&self) -> f64 {
        (self.bid + self.ask) / 2.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenPosition {
    pub decision_id: i64,
    pub symbol: String,
    pub side: Side,
    pub opened_ns: u64,
    pub entry: f64,
    pub stop: f64,
    pub target: f64,
    pub quantity: f64,
    pub margin: f64,
    pub entry_fee: f64,
    pub funding_buffer: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub balance: f64,
    pub peak: f64,
    pub day: u64,
    pub day_start_balance: f64,
    pub daily_losses: f64,
    pub trades_day: u32,
    pub halted: bool,
    pub last_ns: u64,
    pub wins: u64,
    pub losses: u64,
    pub breakeven: u64,
    pub position: Option<OpenPosition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub decision_id: i64,
    pub opened_ns: u64,
    pub closed_ns: u64,
    pub entry_fill: f64,
    pub exit_fill: f64,
    pub quantity: f64,
    pub fees_usd: f64,
    pub funding_cost_usd: f64,
    pub net_usd: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub status: String,
    pub account: Account,
    pub closed: Option<ClosedTrade>,
    pub simulated: bool,
}

fn direction(side: Side) -> f64 {
    match side {
        Side::Long => 1.0,
        Side::Short => -1.0,
    }
}

fn entry_fill(q: &Quote, side: Side, p: &Policy) -> f64 {
    match side {
        Side::Long => q.ask * (1.0 + p.slippage_fraction),
        Side::Short => q.bid * (1.0 - p.slippage_fraction),
    }
}

fn exit_fill(q: &Quote, side: Side, p: &Policy) -> f64 {
    match side {
        Side::Long => q.bid * (1.0 - p.slippage_fraction),
        Side::Short => q.ask * (1.0 + p.slippage_fraction),
    }
}

fn net(position: &OpenPosition, exit: f64, p: &Policy) -> (f64, f64) {
    let fees = position.entry_fee + exit * position.quantity * p.fee_per_side;
    let pnl = direction(position.side) * (exit - position.entry) * position.quantity
        - fees
        - position.funding_buffer;
    (pnl, fees)
}

impl Account {
    pub(crate) fn new(p: &Policy) -> Self {
        Self {
            balance: p.initial_equity,
            peak: p.initial_equity,
            day: 0,
            day_start_balance: p.initial_equity,
            daily_losses: 0.0,
            trades_day: 0,
            halted: false,
            last_ns: 0,
            wins: 0,
            losses: 0,
            breakeven: 0,
            position: None,
        }
    }

    pub(crate) fn equity(&self, q: &Quote, p: &Policy) -> f64 {
        self.balance
            + self
                .position
                .as_ref()
                .map_or(0.0, |pos| net(pos, exit_fill(q, pos.side, p), p).0)
    }

    fn rollover(&mut self, q: &Quote) {
        let day = q.observed_ns / DAY;
        if self.day != day {
            self.day = day;
            self.day_start_balance = self.balance;
            self.daily_losses = 0.0;
            self.trades_day = 0;
        }
    }

    fn exit(&mut self, q: &Quote, p: &Policy) -> ClosedTrade {
        let position = self.position.take().expect("checked open position");
        let fill = exit_fill(q, position.side, p);
        let (pnl, fees) = net(&position, fill, p);
        self.balance += pnl;
        self.peak = self.peak.max(self.balance);
        self.daily_losses += (-pnl).max(0.0);
        if pnl > 0.0 {
            self.wins += 1;
        } else if pnl < 0.0 {
            self.losses += 1;
        } else {
            self.breakeven += 1;
        }
        if self.balance <= self.peak * (1.0 - p.max_drawdown_fraction) {
            self.halted = true;
        }
        ClosedTrade {
            decision_id: position.decision_id,
            opened_ns: position.opened_ns,
            closed_ns: q.observed_ns,
            entry_fill: position.entry,
            exit_fill: fill,
            quantity: position.quantity,
            fees_usd: fees,
            funding_cost_usd: position.funding_buffer,
            net_usd: pnl,
        }
    }

    pub(crate) fn step(
        &mut self,
        p: &Policy,
        q: &Quote,
        agreement: Option<(i64, &Context, &Proposal, u64)>,
    ) -> Result<(&'static str, Option<ClosedTrade>)> {
        if !p.valid() || !q.valid() || q.observed_ns <= self.last_ns {
            return Err("invalid or non-monotonic quote".into());
        }
        if self.position.as_ref().is_some_and(|x| x.symbol != q.symbol) {
            return Err("quote must match the single open position".into());
        }
        self.rollover(q);
        self.last_ns = q.observed_ns;
        if let Some(pos) = &self.position {
            let fill = exit_fill(q, pos.side, p);
            let mark = match pos.side {
                Side::Long => q.bid,
                Side::Short => q.ask,
            };
            let (unrealized, _) = net(pos, fill, p);
            let equity = self.balance + unrealized;
            self.peak = self.peak.max(equity);
            let reason = if equity <= self.peak * (1.0 - p.max_drawdown_fraction) {
                self.halted = true;
                Some("drawdown_stop")
            } else if unrealized <= -pos.margin {
                self.halted = true;
                Some("margin_guard")
            } else if self.daily_losses + (-unrealized).max(0.0)
                >= self.day_start_balance * p.daily_loss_fraction
            {
                Some("daily_loss_stop")
            } else if (pos.side == Side::Long && mark <= pos.stop)
                || (pos.side == Side::Short && mark >= pos.stop)
            {
                Some("stop_loss")
            } else if (pos.side == Side::Long && mark >= pos.target)
                || (pos.side == Side::Short && mark <= pos.target)
            {
                Some("take_profit")
            } else if q.observed_ns - pos.opened_ns >= p.max_hold_seconds * NS {
                Some("max_hold")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok((reason, Some(self.exit(q, p))));
            }
            // Position decisions must refer to the actual simulated position.
            if let Some((_, context, proposal, completed)) = agreement {
                if !fresh(context, completed, q) || !validate(context, proposal) {
                    return Ok(("position_decision_rejected", None));
                }
                let Position::Open {
                    side,
                    entry,
                    stop,
                    target,
                } = context.position
                else {
                    return Ok(("position_context_mismatch", None));
                };
                if context.observed_ns < pos.opened_ns
                    || side != pos.side
                    || entry != pos.entry
                    || stop != pos.stop
                    || target != pos.target
                {
                    return Ok(("position_context_mismatch", None));
                }
                match proposal.action {
                    Action::Exit => return Ok(("ai_exit", Some(self.exit(q, p)))),
                    Action::AdjustStop => {
                        let Some(stop) = proposal.stop else {
                            return Ok(("rejected_stop", None));
                        };
                        let valid = match pos.side {
                            Side::Long => stop >= pos.stop && stop < q.bid,
                            Side::Short => stop <= pos.stop && stop > q.ask,
                        };
                        if valid {
                            self.position.as_mut().expect("checked position").stop = stop;
                            return Ok(("stop_tightened", None));
                        }
                        return Ok(("rejected_stop", None));
                    }
                    Action::AdjustTarget => {
                        let Some(target) = proposal.target else {
                            return Ok(("rejected_target", None));
                        };
                        let valid = match pos.side {
                            Side::Long => target > q.ask && target >= pos.target,
                            Side::Short => target < q.bid && target <= pos.target,
                        };
                        if valid {
                            self.position.as_mut().expect("checked position").target = target;
                            return Ok(("target_adjusted", None));
                        }
                        return Ok(("rejected_target", None));
                    }
                    _ => {}
                }
            }
            return Ok(("hold", None));
        }

        if self.halted
            || self.balance <= 0.0
            || self.daily_losses >= self.day_start_balance * p.daily_loss_fraction
            || self.trades_day >= p.max_trades_day
        {
            return Ok(("risk_halted", None));
        }
        let Some((id, context, proposal, completed)) = agreement else {
            return Ok(("flat", None));
        };
        if !fresh(context, completed, q)
            || !validate(context, proposal)
            || !matches!(context.position, Position::Flat)
        {
            return Ok(("decision_rejected", None));
        }
        if (q.ask - q.bid) / q.mid() > p.max_spread_fraction {
            return Ok(("spread_rejected", None));
        }
        let side = match proposal.action {
            Action::Long => Side::Long,
            Action::Short => Side::Short,
            _ => return Ok(("wait", None)),
        };
        let (Some(limit), Some(stop), Some(target)) =
            (proposal.entry, proposal.stop, proposal.target)
        else {
            return Ok(("invalid_levels", None));
        };
        let entry = entry_fill(q, side, p);
        if ![entry, stop, target].into_iter().all(price) {
            return Ok(("invalid_levels", None));
        }
        let limit_ok = match side {
            Side::Long => entry <= limit && stop < q.bid && target > q.ask,
            Side::Short => entry >= limit && stop > q.ask && target < q.bid,
        };
        if !limit_ok {
            return Ok(("no_fill_or_invalid_levels", None));
        }
        let sign = direction(side);
        let stop_fill = stop * (1.0 - sign * p.slippage_fraction);
        let target_fill = target * (1.0 - sign * p.slippage_fraction);
        let loss_per_unit = sign * (entry - stop_fill)
            + (entry + stop_fill) * p.fee_per_side
            + entry * p.funding_buffer_fraction;
        let reward_per_unit = sign * (target_fill - entry)
            - (entry + target_fill) * p.fee_per_side
            - entry * p.funding_buffer_fraction;
        if loss_per_unit <= 0.0
            || reward_per_unit / loss_per_unit < p.min_net_rr
            || loss_per_unit >= entry / p.leverage
        {
            return Ok(("risk_reward_or_margin_rejected", None));
        }
        let daily_remaining = self.day_start_balance * p.daily_loss_fraction - self.daily_losses;
        let drawdown_remaining = self.balance - self.peak * (1.0 - p.max_drawdown_fraction);
        let budget = (self.balance * p.risk_fraction)
            .min(daily_remaining)
            .min(drawdown_remaining);
        let capital_per_unit = entry / p.leverage + entry * p.fee_per_side + loss_per_unit;
        let step = if q.symbol == "BTCUSD" {
            p.btc_quantity_step
        } else {
            p.eth_quantity_step
        };
        let quantity =
            ((budget / loss_per_unit).min(self.balance / capital_per_unit) / step).floor() * step;
        if !price(quantity)
            || quantity < step
            || quantity * loss_per_unit > budget + 1e-9
            || quantity * capital_per_unit > self.balance + 1e-9
        {
            return Ok(("size_rejected", None));
        }
        self.position = Some(OpenPosition {
            decision_id: id,
            symbol: q.symbol.clone(),
            side,
            opened_ns: q.observed_ns,
            entry,
            stop,
            target,
            quantity,
            margin: entry * quantity / p.leverage,
            entry_fee: entry * quantity * p.fee_per_side,
            funding_buffer: entry * quantity * p.funding_buffer_fraction,
        });
        self.trades_day += 1;
        Ok(("paper_open", None))
    }
}

fn fresh(c: &Context, completed: u64, q: &Quote) -> bool {
    c.symbol == q.symbol
        && c.observed_ns <= completed
        && completed < q.observed_ns
        && q.observed_ns - c.observed_ns <= TTL
        && price(c.price)
        && (q.mid() / c.price - 1.0).abs() <= 0.002
}

pub struct Engine {
    conn: Connection,
}

impl Engine {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS risk_state (
                id INTEGER PRIMARY KEY CHECK(id=1), policy_json TEXT NOT NULL, account_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS risk_event (
                observed_ns INTEGER PRIMARY KEY, event_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS risk_used_decision (id INTEGER PRIMARY KEY);",
        )?;
        Ok(Self { conn })
    }

    /// Atomic event + state + consumed-decision commit. Invalid inputs do not advance state.
    /// Caller supplies offline quote timestamps; no actual order is ever submitted.
    pub fn apply(&mut self, p: &Policy, q: &Quote, memory: &Memory) -> Result<Event> {
        if !p.valid() || !q.valid() {
            return Err("invalid policy or quote".into());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored: Option<(String, String)> = tx
            .query_row(
                "SELECT policy_json,account_json FROM risk_state WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let mut account = match stored {
            Some((policy, state)) => {
                if serde_json::from_str::<Policy>(&policy)? != *p {
                    return Err("paper policy immutable for this database".into());
                }
                serde_json::from_str::<Account>(&state)?
            }
            None => Account::new(p),
        };
        // Malformed/reused decisions never prevent a protective quote evaluation.
        let mut owned = None;
        if let Some(id) = q.decision_id {
            let used = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM risk_used_decision WHERE id=?1)",
                [id],
                |r| r.get::<_, bool>(0),
            )?;
            if !used
                && let Ok((c, proposal, completed)) = memory.accepted(id)
                && completed < q.observed_ns
            {
                owned = Some((id, c, proposal, completed));
            }
        }
        let agreement = owned
            .as_ref()
            .map(|(id, c, proposal, t)| (*id, c, proposal, *t));
        let (status, closed) = account.step(p, q, agreement)?;
        if let Some((id, _, _, _)) = owned {
            tx.execute("INSERT INTO risk_used_decision VALUES (?1)", [id])?;
        }
        let event = Event {
            status: status.into(),
            account,
            closed,
            simulated: true,
        };
        tx.execute(
            "INSERT INTO risk_event VALUES (?1,?2)",
            params![q.observed_ns, serde_json::to_string(&event)?],
        )?;
        tx.execute(
            "INSERT INTO risk_state VALUES (1,?1,?2) ON CONFLICT(id)
             DO UPDATE SET account_json=excluded.account_json",
            params![
                serde_json::to_string(p)?,
                serde_json::to_string(&event.account)?
            ],
        )?;
        tx.commit()?;
        Ok(event)
    }
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(65_537)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 65_536 {
        return Err("paper input too large".into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// Selective Barter integration: independent statistics, not exchange routing.
#[cfg(feature = "trading-barter")]
pub fn barter_win_rate(account: &Account) -> Option<String> {
    use barter::statistic::metric::win_rate::WinRate;
    let wins = i64::try_from(account.wins).ok()?;
    let total = i64::try_from(
        account
            .wins
            .checked_add(account.losses)?
            .checked_add(account.breakeven)?,
    )
    .ok()?;
    WinRate::calculate(wins.into(), total.into()).map(|x| x.value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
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
        }
    }

    fn quote(t: u64, bid: f64, ask: f64) -> Quote {
        Quote {
            symbol: "BTCUSD".into(),
            observed_ns: t * NS,
            bid,
            ask,
            decision_id: None,
        }
    }

    fn context() -> Context {
        Context {
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            observed_ns: 100 * NS,
            price: 100.0,
            frames: Vec::new(),
            position: Position::Flat,
        }
    }

    fn long() -> Proposal {
        Proposal {
            action: Action::Long,
            entry: Some(100.05),
            stop: Some(99.0),
            target: Some(103.0),
            reason: "fixture".into(),
        }
    }

    #[test]
    fn entry_sized_with_costs_and_stop_uses_gap_quote() {
        let p = policy();
        let mut a = Account::new(&p);
        let c = context();
        let proposal = long();
        let result = a
            .step(
                &p,
                &quote(102, 100.0, 100.05),
                Some((1, &c, &proposal, 101 * NS)),
            )
            .unwrap();
        assert_eq!(result.0, "paper_open");
        let pos = a.position.as_ref().unwrap();
        assert!(pos.quantity > 0.0 && pos.margin < a.balance);
        let result = a.step(&p, &quote(103, 98.5, 98.55), None).unwrap();
        let trade = result.1.unwrap();
        assert_eq!(trade.exit_fill, 98.5);
        assert!(trade.net_usd < 0.0 && trade.fees_usd > 0.0);
        assert_eq!(a.losses, 1);
        assert!(a.position.is_none());
    }

    #[test]
    fn rejects_future_stale_wide_spread_and_no_fill() {
        let p = policy();
        let c = context();
        let proposal = long();
        for (t, bid, ask, completed) in [
            (102, 100.0, 100.05, 103),
            (230, 100.0, 100.05, 101),
            (102, 99.9, 100.1, 101),
            (102, 100.04, 100.08, 101),
        ] {
            let mut a = Account::new(&p);
            a.step(
                &p,
                &quote(t, bid, ask),
                Some((1, &c, &proposal, completed * NS)),
            )
            .unwrap();
            assert!(a.position.is_none());
        }
    }

    #[test]
    fn target_and_drawdown_and_duplicate_quote() {
        let p = policy();
        let c = context();
        let proposal = long();
        let mut a = Account::new(&p);
        a.step(
            &p,
            &quote(102, 100.0, 100.05),
            Some((1, &c, &proposal, 101 * NS)),
        )
        .unwrap();
        let t = a
            .step(&p, &quote(103, 103.0, 103.05), None)
            .unwrap()
            .1
            .unwrap();
        assert!(t.net_usd > 0.0);
        assert_eq!(a.wins, 1);
        assert!(a.step(&p, &quote(103, 103.0, 103.05), None).is_err());
        let mut a = Account::new(&p);
        a.step(
            &p,
            &quote(102, 100.0, 100.05),
            Some((1, &c, &proposal, 101 * NS)),
        )
        .unwrap();
        a.step(&p, &quote(103, 80.0, 80.05), None).unwrap();
        assert!(a.halted);
    }

    #[cfg(feature = "trading-barter")]
    #[test]
    fn barter_metric_is_used() {
        let mut a = Account::new(&policy());
        assert!(barter_win_rate(&a).is_none());
        a.wins = 3;
        a.losses = 1;
        assert_eq!(barter_win_rate(&a).as_deref(), Some("0.75"));
    }
}
