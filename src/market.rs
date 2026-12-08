//! Read-only market context produced by the local collector adapter.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: u64 = 65_536;
const MAX_SNAPSHOT_AGE_NS: u64 = 10_000_000_000;
const MAX_TRADE_AGE_NS: u64 = 15_000_000_000;
const MAX_STATUS_AGE_NS: u64 = 45_000_000_000;

#[derive(Deserialize, Serialize)]
pub(crate) struct Frame {
    pub(crate) minutes: u32,
    pub(crate) closed_bars: usize,
    pub(crate) last_close_ns: Option<u64>,
    pub(crate) ema20: Option<f64>,
    pub(crate) ema50: Option<f64>,
    pub(crate) rsi14: Option<f64>,
    pub(crate) atr14: Option<f64>,
    pub(crate) trend: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Snapshot {
    schema: u32,
    pub(crate) symbol: String,
    pub(crate) source: String,
    pub(crate) generated_ns: u64,
    collector_status_ns: u64,
    last_trade_ns: u64,
    status: String,
    pub(crate) price: Option<f64>,
    pub(crate) frames: Vec<Frame>,
}

fn age_valid(now: u64, stamp: u64, limit: u64) -> bool {
    stamp > 0 && now.checked_sub(stamp).is_some_and(|age| age <= limit)
}

pub(crate) fn validated(s: &Snapshot, symbol: &str, now: u64) -> bool {
    let sources = match symbol {
        "BTCUSD" => ["delta", "delta_backup"],
        "ETHUSD" => ["eth_delta", "eth_delta_backup"],
        _ => return false,
    };
    s.schema == 1
        && s.symbol == symbol
        && sources.contains(&s.source.as_str())
        && s.status == "observing"
        && age_valid(now, s.generated_ns, MAX_SNAPSHOT_AGE_NS)
        && age_valid(now, s.collector_status_ns, MAX_STATUS_AGE_NS)
        && age_valid(now, s.last_trade_ns, MAX_TRADE_AGE_NS)
        && s.last_trade_ns <= s.generated_ns
        && s.collector_status_ns <= s.generated_ns
        && s.price.is_some_and(|p| p.is_finite() && p > 0.0)
        && s.frames.len() == 5
        && s.frames
            .iter()
            .zip([1, 5, 15, 60, 240])
            .all(|(f, minutes)| {
                f.minutes == minutes
                    && f.closed_bars <= 60
                    && f.last_close_ns.is_none_or(|t| t <= s.generated_ns)
                    && f.ema20.is_none_or(|v| v.is_finite() && v > 0.0)
                    && f.ema50.is_none_or(|v| v.is_finite() && v > 0.0)
                    && f.rsi14.is_none_or(|v| (0.0..=100.0).contains(&v))
                    && f.atr14.is_none_or(|v| v.is_finite() && v >= 0.0)
            })
}

pub(crate) fn read_snapshot(path: PathBuf) -> Option<Snapshot> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

async fn market(State(dir): State<PathBuf>, Path(symbol): Path<String>) -> Response {
    if !matches!(symbol.as_str(), "BTCUSD" | "ETHUSD") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = dir.join(format!("market-{symbol}.json"));
    let snapshot = tokio::task::spawn_blocking(move || read_snapshot(file))
        .await
        .ok()
        .flatten();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_nanos()).ok())
        .unwrap_or(0);
    match snapshot {
        Some(s) if validated(&s, &symbol, now) => Json(s).into_response(),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status":"market_unavailable","symbol":symbol})),
        )
            .into_response(),
    }
}

pub fn router(state_dir: PathBuf) -> Router {
    Router::new()
        .route("/market/{symbol}", get(market))
        .with_state(state_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    fn fixture(now: u64) -> Snapshot {
        Snapshot {
            schema: 1,
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            generated_ns: now,
            collector_status_ns: now,
            last_trade_ns: now,
            status: "observing".into(),
            price: Some(80_000.0),
            frames: [1, 5, 15, 60, 240]
                .into_iter()
                .map(|minutes| Frame {
                    minutes,
                    closed_bars: 0,
                    last_close_ns: None,
                    ema20: None,
                    ema50: None,
                    rsi14: None,
                    atr14: None,
                    trend: None,
                })
                .collect(),
        }
    }

    #[test]
    fn rejects_stale_future_wrong_source_and_unhealthy() {
        let now = 100_000_000_000;
        let mut s = fixture(now);
        assert!(validated(&s, "BTCUSD", now));
        assert!(!validated(&s, "ETHUSD", now));
        assert!(!validated(&s, "BTCUSD", now - 1));
        assert!(!validated(&s, "BTCUSD", now + MAX_SNAPSHOT_AGE_NS + 1));
        s.source = "eth_delta".into();
        assert!(!validated(&s, "BTCUSD", now));
        s.source = "delta".into();
        s.status = "unavailable".into();
        assert!(!validated(&s, "BTCUSD", now));
    }

    #[tokio::test]
    async fn missing_and_unknown_symbols_fail_closed() {
        let r = router(PathBuf::from("/nonexistent-m2-test"));
        for (uri, expected) in [
            ("/market/BTCUSD", StatusCode::SERVICE_UNAVAILABLE),
            ("/market/XAUTUSD", StatusCode::NOT_FOUND),
        ] {
            let response = r
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}
