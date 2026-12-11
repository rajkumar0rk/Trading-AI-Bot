//! Loopback-only read-only operational dashboard. No credentials or order routes.
use crate::{
    market, memory,
    replay::{Mode, Settings, Stats},
    risk::Account,
};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const NS: u64 = 1_000_000_000;

fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_millis(100))?;
    Ok(conn)
}

fn unavailable() -> Value {
    json!({"status":"unavailable"})
}

fn paper(dir: &Path, symbol: &str, now: u64) -> Option<Value> {
    let name = match symbol {
        "BTCUSD" => "paper-btc.sqlite3",
        "ETHUSD" => "paper-eth.sqlite3",
        _ => return None,
    };
    let conn = open(&dir.join(name)).ok()?;
    let (settings, account, stats): (String, String, String) = conn
        .query_row(
            "SELECT settings,account,stats FROM stream_state WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    let settings: Settings = serde_json::from_str(&settings).ok()?;
    let account: Account = serde_json::from_str(&account).ok()?;
    let stats: Stats = serde_json::from_str(&stats).ok()?;
    if settings.mode != Mode::Paper || settings.symbol != symbol || !settings.policy.valid() {
        return None;
    }
    let age = now.checked_sub(stats.last_ns).filter(|_| stats.last_ns > 0);
    let status = if age.is_some_and(|a| a <= 5 * NS) {
        "observing"
    } else {
        "stale"
    };
    Some(json!({
        "status":status, "age_seconds":age.map(|a|a/NS), "simulated":true,
        "initial_equity":settings.policy.initial_equity,
        "balance":account.balance,"equity":stats.equity,
        "net_pnl":stats.realized_net_usd,"fees":stats.fees_usd,
        "funding_estimate":stats.funding_estimate_usd,
        "wins":account.wins,"losses":account.losses,"breakeven":account.breakeven,
        "drawdown_fraction":stats.max_equity_drawdown,"halted":account.halted,
        "position":account.position,"quotes":stats.quotes,"gaps":stats.gaps,
        "gaps_with_position":stats.gaps_with_position,"memory_errors":stats.memory_errors,
    }))
}

fn quota(dir: &Path, now: u64) -> Option<Value> {
    let conn = open(&dir.join("ai-quota.sqlite3")).ok()?;
    let now = i64::try_from(now / NS).ok()?;
    let mut stmt = conn
        .prepare(
            "SELECT provider,model,COUNT(*),COALESCE(SUM(charged),0),
                COALESCE(SUM(CASE WHEN state='failed' OR state='unknown' THEN 1 ELSE 0 END),0)
         FROM quota_attempt WHERE started>?1 AND started<=?2
         GROUP BY provider,model ORDER BY provider,model LIMIT 20",
        )
        .ok()?;
    let rows = stmt
        .query_map(params![now.saturating_sub(86_400), now], |r| {
            Ok(
                json!({"provider":r.get::<_,String>(0)?,"model":r.get::<_,String>(1)?,
            "requests":r.get::<_,i64>(2)?,"charged_tokens":r.get::<_,i64>(3)?,
            "failed_or_unknown":r.get::<_,i64>(4)?}),
            )
        })
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    Some(json!({"status":"available","scope":"local_rolling_24h_not_provider_quota","models":rows}))
}

fn status(dir: &Path, now: u64) -> Value {
    let memory = memory::Memory::open_read_only(&dir.join("ai-memory.sqlite3")).ok();
    let symbols: Vec<_> = ["BTCUSD", "ETHUSD"]
        .into_iter()
        .map(|symbol| {
            let observed = market::read_snapshot(dir.join(format!("market-{symbol}.json")))
                .filter(|s| market::validated(s, symbol, now));
            let market = observed.map_or_else(unavailable, |s| {
                json!({
                    "status":"observing","source":s.source,"price":s.price,
                    "age_seconds":(now-s.generated_ns)/NS,
                    "frames":s.frames
                })
            });
            let decisions = memory
                .as_ref()
                .and_then(|m| m.history(symbol, now).ok())
                .map_or_else(unavailable, |h| json!({"status":"available","counts":h}));
            json!({"symbol":symbol,"market":market,"decisions":decisions,
            "paper":paper(dir,symbol,now).unwrap_or_else(unavailable)})
        })
        .collect();
    let private_ws=std::fs::File::open(dir.join("demo-private-status.json")).ok()
        .and_then(|file| {
            use std::io::Read;
            let mut bytes=Vec::new();
            file.take(4097).read_to_end(&mut bytes).ok()?;
            if bytes.len()>4096{return None;}
            serde_json::from_slice::<Value>(&bytes).ok()
        })
        .filter(|v|v["generated_ns"].as_u64().and_then(|t|now.checked_sub(t)).is_some_and(|age|age<=15*NS))
        .map_or_else(unavailable,|v|json!({"status":"available","authenticated":v["authenticated"]==true,
            "transport_ready":v["transport_ready"]==true,"rest_reconciliation":v["rest_reconciliation"],
            "ws_order_state_verified":false,"orders_enabled":false}));
    json!({"status":"read_only","orders_enabled":false,"automatic_ai":false,"demo_private":private_ws,
        "ai_paid_fallback":false,"generated_ns":now,"symbols":symbols,
        "quota":quota(dir,now).unwrap_or_else(unavailable)})
}

async fn api(State(dir): State<PathBuf>) -> Response {
    match tokio::task::spawn_blocking(move || memory::clock_ns().ok().map(|now| status(&dir, now)))
        .await
    {
        Ok(Some(value)) => ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response(),
        _ => (StatusCode::SERVICE_UNAVAILABLE, Json(unavailable())).into_response(),
    }
}

async fn page() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Html(include_str!("../dashboard/index.html")),
    )
}

pub fn router(dir: PathBuf) -> Router {
    Router::new()
        .route("/", get(page))
        .route(
            "/dashboard.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    include_str!("../dashboard/dashboard.js"),
                )
            }),
        )
        .route(
            "/dashboard.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../dashboard/dashboard.css"),
                )
            }),
        )
        .route("/api/status", get(api))
        .with_state(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[test]
    fn missing_state_is_unavailable_not_zero_profit() {
        let dir = Path::new("/nonexistent-m9-dashboard-state");
        let result = status(dir, 100 * NS);
        assert_eq!(result["symbols"][0]["market"]["status"], "unavailable");
        assert_eq!(result["symbols"][0]["paper"]["status"], "unavailable");
        assert_eq!(result["quota"]["status"], "unavailable");
        assert_eq!(result["orders_enabled"], false);
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn dashboard_routes_are_read_only() {
        let r = router(PathBuf::from("/nonexistent-m9-dashboard-state"));
        for (method, uri, expected) in [
            ("GET", "/", StatusCode::OK),
            ("GET", "/api/status", StatusCode::OK),
            ("POST", "/api/status", StatusCode::METHOD_NOT_ALLOWED),
            ("GET", "/orders", StatusCode::NOT_FOUND),
        ] {
            let response = r
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}
