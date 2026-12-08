//! Persistent local quota accounting, conservative rolling windows.
use crate::ai::{Provider, Selection};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use std::{collections::HashSet, error::Error, io::Read, path::Path, time::Duration};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const DAY: i64 = 86_400;
const MINUTE: i64 = 60;
const MAX_RESERVATION: i64 = 32_768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Routine,
    PositionReview,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub requests_day: i64,
    pub tokens_day: i64,
    pub requests_minute: i64,
    pub tokens_minute: i64,
    pub reserve_requests: i64,
    pub reserve_tokens: i64,
}

impl Limits {
    fn valid(&self) -> bool {
        (1..=100_000).contains(&self.requests_day)
            && (1..=100_000_000).contains(&self.tokens_day)
            && (1..=self.requests_day).contains(&self.requests_minute)
            && (1..=self.tokens_day).contains(&self.tokens_minute)
            && (0..self.requests_day).contains(&self.reserve_requests)
            && (0..self.tokens_day).contains(&self.reserve_tokens)
    }

    fn allows(&self, day: (i64, i64), minute: (i64, i64), estimate: i64, p: Priority) -> bool {
        let reserve = p == Priority::Routine;
        let requests = self.requests_day - if reserve { self.reserve_requests } else { 0 };
        let tokens = self.tokens_day - if reserve { self.reserve_tokens } else { 0 };
        day.0 < requests
            && estimate <= tokens.saturating_sub(day.1)
            && minute.0 < self.requests_minute
            && estimate <= self.tokens_minute.saturating_sub(minute.1)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelPolicy {
    model: String,
    limits: Limits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderPolicy {
    provider: String,
    limits: Limits,
    models: Vec<ModelPolicy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    providers: Vec<ProviderPolicy>,
}

impl Policy {
    pub fn load(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(65_537)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 65_536 {
            return Err("quota policy too large".into());
        }
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let policy: Self = serde_json::from_slice(bytes)?;
        let mut providers = HashSet::new();
        if policy.providers.is_empty() || policy.providers.len() > 3 {
            return Err("invalid provider count".into());
        }
        for p in &policy.providers {
            let mut models = HashSet::new();
            if !providers.insert(&p.provider) || !p.limits.valid() || p.models.is_empty() {
                return Err("invalid provider policy".into());
            }
            for m in &p.models {
                if !models.insert(&m.model)
                    || !m.limits.valid()
                    || Selection::parse(&p.provider, &m.model).is_err()
                {
                    return Err("invalid model policy".into());
                }
            }
        }
        Ok(policy)
    }

    pub fn candidates(&self) -> Vec<Selection> {
        self.providers
            .iter()
            .flat_map(|p| {
                p.models
                    .iter()
                    .filter_map(|m| Selection::parse(&p.provider, &m.model).ok())
            })
            .collect()
    }

    fn limits(&self, selection: Selection) -> Option<(&Limits, &Limits)> {
        let p = self
            .providers
            .iter()
            .find(|p| p.provider == provider_name(selection.provider()))?;
        let m = p.models.iter().find(|m| m.model == selection.model())?;
        Some((&p.limits, &m.limits))
    }
}

pub fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Groq => "groq",
        Provider::Gemini => "gemini",
        Provider::OpenRouter => "openrouter",
    }
}

pub fn unix_seconds() -> Result<i64> {
    Ok(i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    )?)
}

pub struct Ledger {
    conn: Connection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    id: i64,
    pub selection: Selection,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        Self::new(Connection::open(path)?)
    }

    fn new(conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS quota_attempt (
                id INTEGER PRIMARY KEY,
                provider TEXT NOT NULL, model TEXT NOT NULL,
                started INTEGER NOT NULL, reserved INTEGER NOT NULL,
                charged INTEGER NOT NULL, observed INTEGER,
                state TEXT NOT NULL CHECK(state IN ('reserved','ok','unknown','failed'))
            );
            CREATE INDEX IF NOT EXISTS quota_time ON quota_attempt(provider, started, model);
            CREATE TABLE IF NOT EXISTS quota_cooldown (
                provider TEXT PRIMARY KEY, until_time INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS quota_clock (
                id INTEGER PRIMARY KEY CHECK(id = 1), last_seen INTEGER NOT NULL
            );
            INSERT OR IGNORE INTO quota_clock VALUES (1, 0);",
        )?;
        Ok(Self { conn })
    }

    fn clock(tx: &Connection, now: i64) -> Result<()> {
        let last: i64 = tx.query_row("SELECT last_seen FROM quota_clock WHERE id=1", [], |r| {
            r.get(0)
        })?;
        if now <= 0 || now < last || now > i64::MAX - DAY {
            return Err("quota clock is invalid or moved backwards".into());
        }
        tx.execute("UPDATE quota_clock SET last_seen=?1 WHERE id=1", [now])?;
        Ok(())
    }

    fn usage(
        tx: &Connection,
        provider: &str,
        model: Option<&str>,
        start: i64,
    ) -> rusqlite::Result<(i64, i64)> {
        tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(charged),0) FROM quota_attempt
             WHERE provider=?1 AND (?2 IS NULL OR model=?2) AND started>?3",
            params![provider, model, start],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    /// Atomically reserve before any outbound call; configured order determines fallback.
    /// No automatic retry or network request is performed here.
    pub fn reserve(
        &mut self,
        policy: &Policy,
        candidates: &[Selection],
        now: i64,
        estimate: i64,
        priority: Priority,
    ) -> Result<Option<Reservation>> {
        if !(1..=MAX_RESERVATION).contains(&estimate) {
            return Err("invalid token reservation".into());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::clock(&tx, now)?;
        for &selection in candidates {
            let Some((provider_limit, model_limit)) = policy.limits(selection) else {
                continue;
            };
            let provider = provider_name(selection.provider());
            let model = selection.model();
            let cooldown: Option<i64> = tx
                .query_row(
                    "SELECT until_time FROM quota_cooldown WHERE provider=?1",
                    [provider],
                    |r| r.get(0),
                )
                .optional()?;
            if cooldown.is_some_and(|until| until > now) {
                continue;
            }
            let pd = Self::usage(&tx, provider, None, now - DAY)?;
            let pm = Self::usage(&tx, provider, None, now - MINUTE)?;
            let md = Self::usage(&tx, provider, Some(model), now - DAY)?;
            let mm = Self::usage(&tx, provider, Some(model), now - MINUTE)?;
            if !provider_limit.allows(pd, pm, estimate, priority)
                || !model_limit.allows(md, mm, estimate, priority)
            {
                continue;
            }
            tx.execute(
                "INSERT INTO quota_attempt(provider,model,started,reserved,charged,state)
                 VALUES (?1,?2,?3,?4,?4,'reserved')",
                params![provider, model, now, estimate],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            return Ok(Some(Reservation { id, selection }));
        }
        tx.commit()?;
        Ok(None)
    }

    /// Never refunds reservations: missing usage, timeout and crashes consume the estimate.
    /// Observed usage above the estimate is charged and quarantines the provider for 24h.
    pub fn finish(
        &mut self,
        reservation: Reservation,
        now: i64,
        observed: Option<u64>,
        success: bool,
    ) -> Result<()> {
        let observed = observed.map(i64::try_from).transpose()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::clock(&tx, now)?;
        let provider = provider_name(reservation.selection.provider());
        let reserved: i64 = tx.query_row(
            "SELECT reserved FROM quota_attempt
             WHERE id=?1 AND provider=?2 AND model=?3 AND state='reserved'",
            params![reservation.id, provider, reservation.selection.model()],
            |r| r.get(0),
        )?;
        let charge = reserved.max(observed.unwrap_or(reserved));
        let state = if !success {
            "failed"
        } else if observed.is_none() {
            "unknown"
        } else {
            "ok"
        };
        tx.execute(
            "UPDATE quota_attempt SET charged=?1, observed=?2, state=?3 WHERE id=?4",
            params![charge, observed, state, reservation.id],
        )?;
        let cooldown = if charge > reserved {
            DAY
        } else if !success || observed.is_none() {
            MINUTE
        } else {
            0
        };
        if cooldown > 0 {
            tx.execute(
                "INSERT INTO quota_cooldown VALUES (?1,?2) ON CONFLICT(provider)
                 DO UPDATE SET until_time=MAX(until_time,excluded.until_time)",
                params![provider, now + cooldown],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        let limits = serde_json::json!({
            "requests_day":4,"tokens_day":4000,"requests_minute":2,
            "tokens_minute":2000,"reserve_requests":1,"reserve_tokens":1000
        });
        Policy::parse(
            serde_json::to_string(&serde_json::json!({"providers":[
                {"provider":"groq","limits":limits,"models":[
                    {"model":"openai/gpt-oss-20b","limits":limits},
                    {"model":"openai/gpt-oss-120b","limits":limits}
                ]},
                {"provider":"openrouter","limits":limits,"models":[
                    {"model":"openrouter/free","limits":limits}
                ]}
            ]}))
            .unwrap()
            .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn shared_caps_fallback_and_position_reserve() {
        let p = policy();
        let c = p.candidates();
        let mut l = Ledger::new(Connection::open_in_memory().unwrap()).unwrap();
        let n = 100_000;
        for i in 0..2 {
            assert!(
                l.reserve(&p, &c[i..i + 1], n, 1000, Priority::Routine)
                    .unwrap()
                    .is_some()
            );
        }
        let fallback = l
            .reserve(&p, &c, n, 1000, Priority::Routine)
            .unwrap()
            .unwrap();
        assert_eq!(fallback.selection.provider(), Provider::OpenRouter);
        assert!(
            l.reserve(&p, &c[..1], n + 60, 1000, Priority::Routine)
                .unwrap()
                .is_some()
        );
        assert!(
            l.reserve(&p, &c[..2], n + 60, 1000, Priority::Routine)
                .unwrap()
                .is_none()
        );
        assert!(
            l.reserve(&p, &c[..1], n + 60, 1000, Priority::PositionReview)
                .unwrap()
                .is_some()
        );
        assert!(
            l.reserve(&p, &c[..1], n + DAY + 60, 1000, Priority::Routine)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn unknown_usage_and_overrun_are_conservative() {
        let p = policy();
        let c = p.candidates();
        let mut l = Ledger::new(Connection::open_in_memory().unwrap()).unwrap();
        let n = 100_000;
        let a = l
            .reserve(&p, &c, n, 1000, Priority::Routine)
            .unwrap()
            .unwrap();
        l.finish(a, n, None, false).unwrap();
        assert!(l.finish(a, n, Some(0), true).is_err());
        assert!(
            l.reserve(&p, &c[..2], n + 1, 1000, Priority::Routine)
                .unwrap()
                .is_none()
        );
        let b = l
            .reserve(&p, &c[..2], n + 60, 1000, Priority::Routine)
            .unwrap()
            .unwrap();
        l.finish(b, n + 60, Some(3000), true).unwrap();
        assert!(
            l.reserve(&p, &c[..2], n + 120, 1000, Priority::PositionReview)
                .unwrap()
                .is_none()
        );
        assert!(l.reserve(&p, &c, n - 1, 1000, Priority::Routine).is_err());
    }

    #[test]
    fn unconfigured_and_invalid_limits_fail_closed() {
        assert!(Policy::parse(br#"{"providers":[]}"#).is_err());
        let p = policy();
        let mut l = Ledger::new(Connection::open_in_memory().unwrap()).unwrap();
        let c = Selection::parse("gemini", "gemini-3.5-flash-lite").unwrap();
        assert!(
            l.reserve(&p, &[c], 100_000, 1000, Priority::Routine)
                .unwrap()
                .is_none()
        );
        assert!(
            l.reserve(&p, &p.candidates(), 100_000, 0, Priority::Routine)
                .is_err()
        );
    }
}
