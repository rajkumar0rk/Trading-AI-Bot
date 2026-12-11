//! Native Rust Delta India Demo client. Manual, single-attempt, fail-closed.
use crate::{
    config::Config,
    decision::{Action, Context, Position, Proposal},
    memory::{self, Memory},
    quota::Result,
};
use reqwest::{Client, Method};
use ring::{digest, hmac};
use rusqlite::{Connection, params};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

pub const BASE: &str = "https://cdn-ind.testnet.deltaex.org";
const NS: u64 = 1_000_000_000;
const QUERY: &str = "?state=open,pending&page_size=100";

fn ensure(ok: bool, msg: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(msg.into()) }
}
fn d(s: &str) -> Decimal {
    s.parse().expect("constant decimal")
}
fn num(v: &Value) -> Result<Decimal> {
    let n: Decimal = match v {
        Value::Number(n) => n.to_string().parse()?,
        Value::String(s) => s.parse()?,
        _ => return Err("invalid numeric field".into()),
    };
    ensure(n.abs() <= d("1000000000000"), "numeric bound")?;
    Ok(n)
}
fn id(v: &Value) -> Result<u64> {
    let n = v
        .as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .ok_or("invalid identity")?;
    ensure(n > 0, "invalid identity")?;
    Ok(n)
}
fn contract(symbol: &str) -> Result<Decimal> {
    match symbol {
        "BTCUSD" => Ok(d(".001")),
        "ETHUSD" => Ok(d(".01")),
        _ => Err("unsupported symbol".into()),
    }
}
pub fn sign(
    secret: &str,
    method: &str,
    stamp: &str,
    path: &str,
    query: &str,
    body: &str,
) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut ctx = hmac::Context::with_key(&key);
    for p in [method, stamp, path, query, body] {
        ctx.update(p.as_bytes());
    }
    ctx.sign()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct Demo {
    http: Client,
    key: String,
    secret: String,
}
impl Demo {
    fn new(endpoint: &str, key: String, secret: String) -> Result<Self> {
        ensure(endpoint == BASE, "explicit Demo endpoint required")?;
        ensure(
            !key.is_empty() && !secret.is_empty(),
            "Demo credentials required",
        )?;
        let http = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self { http, key, secret })
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        query: &str,
        payload: Option<&Value>,
    ) -> Result<Value> {
        ensure(
            path.starts_with("/v2/")
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b)),
            "invalid route",
        )?;
        ensure(query.is_empty() || query == QUERY, "invalid query")?;
        if method == Method::POST {
            ensure(
                path == "/v2/orders"
                    && query.is_empty()
                    && payload.is_some()
                    && env_is("AI_DEMO_WRITE", "YES"),
                "write gate closed",
            )?;
        } else {
            ensure(
                method == Method::GET && payload.is_none(),
                "unsupported method",
            )?;
        }
        let stamp = (memory::clock_ns()? / NS).to_string();
        let body = payload.map(Value::to_string).unwrap_or_default();
        let sig = sign(&self.secret, method.as_str(), &stamp, path, query, &body);
        let mut req = self
            .http
            .request(method.clone(), format!("{BASE}{path}{query}"))
            .header("api-key", &self.key)
            .header("timestamp", stamp)
            .header("signature", sig)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("User-Agent", "Trading-AI-Bot-Rust");
        if method == Method::POST {
            req = req.body(body);
        }
        let mut resp = req
            .send()
            .await
            .map_err(|_| "Demo transport failed; write may be unknown")?;
        ensure(
            resp.status().is_success(),
            "Demo HTTP rejection; reconcile before further action",
        )?;
        let mut raw = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| "Demo response interrupted")?
        {
            ensure(
                raw.len() + chunk.len() <= 1_048_576,
                "Demo response too large",
            )?;
            raw.extend_from_slice(&chunk);
        }
        let v: Value = serde_json::from_slice(&raw).map_err(|_| "invalid Demo JSON")?;
        ensure(
            v["success"] == true && v.get("result").is_some(),
            "Demo unsuccessful response",
        )?;
        Ok(v)
    }
    async fn get(&self, path: &str, query: &str) -> Result<Value> {
        self.request(Method::GET, path, query, None).await
    }
}
fn rows(v: &Value) -> Result<&Vec<Value>> {
    ensure(
        v.get("meta")
            .is_none_or(|m| m.is_object() && (m["after"].is_null() || m["after"] == "")),
        "pagination unverified",
    )?;
    v["result"]
        .as_array()
        .ok_or_else(|| "list response invalid".into())
}
fn profile(prefs: &Value, profile: &Value, expected: u64) -> Result<()> {
    ensure(
        id(&prefs["user_id"])? == expected && id(&profile["id"])? == expected,
        "account mismatch",
    )?;
    ensure(
        prefs["default_auto_topup"] == false
            && profile["margin_mode"] == "isolated"
            && prefs.get("margin_mode").is_none_or(|v| v == "isolated"),
        "isolated margin or auto topup unverified",
    )
}
struct Account {
    pid: u64,
    tick: Decimal,
    available: Decimal,
    fee: Decimal,
}
async fn preflight(c: &Demo, expected: u64, symbol: &str) -> Result<Account> {
    let prefs = c.get("/v2/users/trading_preferences", "").await?;
    let p = c.get("/v2/profile", "").await?;
    profile(&prefs["result"], &p["result"], expected)?;
    let positions = c.get("/v2/positions/margined", "").await?;
    for p in rows(&positions)? {
        ensure(num(&p["size"])? == Decimal::ZERO, "account not flat")?;
    }
    let orders = c.get("/v2/orders", QUERY).await?;
    ensure(rows(&orders)?.is_empty(), "active orders exist")?;
    let wallet = c.get("/v2/wallet/balances", "").await?;
    let usd: Vec<_> = rows(&wallet)?
        .iter()
        .filter(|x| x["asset_symbol"] == "USD")
        .collect();
    ensure(usd.len() == 1, "USD wallet ambiguous")?;
    let available = num(&usd[0]["available_balance"])?;
    ensure(available > Decimal::ZERO, "balance insufficient")?;
    let prod = c.get(&format!("/v2/products/{symbol}"), "").await?;
    let p = &prod["result"];
    ensure(
        p["symbol"] == symbol
            && p["state"] == "live"
            && p["trading_status"] == "operational"
            && num(&p["contract_value"])? == contract(symbol)?,
        "contract mismatch",
    )?;
    let pid = id(&p["id"])?;
    let tick = num(&p["tick_size"])?;
    let fee = num(&p["taker_commission_rate"])?;
    ensure(
        tick >= d(".00000001") && fee >= Decimal::ZERO && fee <= d(".01"),
        "tick or fee invalid",
    )?;
    let lev = c
        .get(&format!("/v2/products/{pid}/orders/leverage"), "")
        .await?;
    ensure(
        id(&lev["result"]["product_id"])? == pid
            && num(&lev["result"]["leverage"])? == Decimal::ONE,
        "requires verified 1x leverage",
    )?;
    Ok(Account {
        pid,
        tick,
        available,
        fee: fee * d("1.18"),
    })
}
struct Book {
    bid: Decimal,
    ask: Decimal,
    mark: Decimal,
    at: u64,
}
fn fresh(now: u64, at: u64, ttl: u64) -> bool {
    at > 0 && now.checked_sub(at).is_some_and(|age| age <= ttl)
}
fn best(rows: &Value, buy: bool) -> Result<Decimal> {
    let mut result: Option<(Decimal, Decimal)> = None;
    for row in rows.as_array().ok_or("missing book levels")? {
        let p = num(&row["price"])?;
        let s = num(&row["size"])?;
        ensure(
            p > Decimal::ZERO && s >= Decimal::ZERO,
            "invalid book level",
        )?;
        if result.is_none_or(|(old, _)| if buy { p > old } else { p < old }) {
            result = Some((p, s));
        }
    }
    let (p, s) = result.ok_or("empty book")?;
    ensure(s >= Decimal::ONE, "depth below one lot")?;
    Ok(p)
}
async fn book(c: &Demo, symbol: &str) -> Result<Book> {
    let raw = c.get(&format!("/v2/l2orderbook/{symbol}"), "").await?;
    let b = &raw["result"];
    ensure(b["symbol"] == symbol, "book symbol mismatch")?;
    let at = id(&b["last_updated_at"])?
        .checked_mul(1000)
        .ok_or("timestamp overflow")?;
    let bid = best(&b["buy"], true)?;
    let ask = best(&b["sell"], false)?;
    let raw = c.get(&format!("/v2/tickers/{symbol}"), "").await?;
    let t = &raw["result"];
    ensure(t["symbol"] == symbol, "ticker symbol mismatch")?;
    let stamp = id(&t["timestamp"])?;
    let mark_at = stamp
        .checked_mul(if stamp >= 100_000_000_000_000 {
            1000
        } else {
            NS
        })
        .ok_or("timestamp overflow")?;
    let mark = num(&t["mark_price"])?;
    let now = memory::clock_ns()?;
    ensure(
        fresh(now, at, 5 * NS) && fresh(now, mark_at, 5 * NS) && bid < ask && mark > Decimal::ZERO,
        "stale or crossed Demo quote",
    )?;
    Ok(Book {
        bid,
        ask,
        mark,
        at: at.min(mark_at),
    })
}
fn decimal_f64(v: f64) -> Result<Decimal> {
    num(&json!(v))
}
fn level(v: Option<f64>) -> Result<Decimal> {
    decimal_f64(v.ok_or("missing proposal level")?)
}
fn prepare(
    ctx: &Context,
    p: &Proposal,
    a: &Account,
    b: &Book,
    cid: &str,
    now: u64,
) -> Result<Value> {
    ensure(
        fresh(now, ctx.observed_ns, 120 * NS) && fresh(now, b.at, 5 * NS),
        "expired proposal or quote",
    )?;
    ensure(
        matches!(ctx.position, Position::Flat)
            && matches!(p.action, Action::Long | Action::Short)
            && crate::decision::validate(ctx, p),
        "invalid entry proposal",
    )?;
    let ref_price = decimal_f64(ctx.price)?;
    let mid = (b.bid + b.ask) / d("2");
    ensure(
        b.bid > Decimal::ZERO
            && b.ask > b.bid
            && b.mark > Decimal::ZERO
            && ref_price > Decimal::ZERO
            && (mid - ref_price).abs() / ref_price <= d(".002")
            && (b.ask - b.bid) / mid <= d(".0002"),
        "drift or spread rejected",
    )?;
    let long = p.action == Action::Long;
    let round = |v: Decimal, up: bool| {
        let n = v / a.tick;
        if up {
            n.ceil() * a.tick
        } else {
            n.floor() * a.tick
        }
    };
    let entry = round(level(p.entry)?, !long);
    let stop = round(level(p.stop)?, long);
    let target = round(level(p.target)?, !long);
    ensure(
        entry > Decimal::ZERO && stop > Decimal::ZERO && target > Decimal::ZERO,
        "invalid rounded price",
    )?;
    ensure(
        if long {
            stop < b.bid.min(b.mark) && entry >= b.ask && target > entry.max(b.mark).max(b.ask)
        } else {
            target < entry.min(b.bid).min(b.mark) && entry <= b.bid && stop > b.ask.max(b.mark)
        },
        "invalid bracket",
    )?;
    ensure(
        (entry - if long { b.ask } else { b.bid }).abs() / mid <= d(".0005"),
        "IOC limit exceeds bound",
    )?;
    let qty = contract(&ctx.symbol)?;
    let fee = a.fee.max(d(".00059"));
    let slip = d(".0001");
    let funding = entry * qty * d(".0005");
    let sign = if long { Decimal::ONE } else { -Decimal::ONE };
    let stop_fill = stop * (Decimal::ONE - sign * slip);
    let target_fill = target * (Decimal::ONE - sign * slip);
    let loss = qty * (sign * (entry - stop_fill) + (entry + stop_fill) * fee) + funding;
    let reward = qty * (sign * (target_fill - entry) - (entry + target_fill) * fee) - funding;
    let capital = d("100").min(a.available);
    ensure(
        loss > Decimal::ZERO
            && loss <= capital * d(".01")
            && reward >= loss * d("1.5")
            && entry * qty * (Decimal::ONE + fee) + loss <= capital,
        "risk, margin or RR rejected",
    )?;
    Ok(
        json!({"product_id":a.pid,"size":1,"side":if long{"buy"}else{"sell"},"order_type":"limit_order",
        "limit_price":entry.to_string(),"time_in_force":"ioc","reduce_only":false,"post_only":false,"client_order_id":cid,
        "bracket_stop_loss_price":stop.to_string(),"bracket_take_profit_price":target.to_string(),"bracket_stop_trigger_method":"mark_price"}),
    )
}
fn env_is(k: &str, v: &str) -> bool {
    std::env::var(k).as_deref() == Ok(v)
}
fn journal(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(1))?;
    db.execute_batch("PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS attempt(slot INTEGER PRIMARY KEY CHECK(slot=1),client_id TEXT NOT NULL,decision_id INTEGER NOT NULL,payload TEXT NOT NULL,state TEXT NOT NULL)")?;
    Ok(db)
}
fn reserve(db: &Connection, decision: i64, payload: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO attempt VALUES(1,?1,?2,?3,'unknown')",
        params![
            payload["client_order_id"]
                .as_str()
                .ok_or("missing client id")?,
            decision,
            payload.to_string()
        ],
    )
    .map_err(|_| "journal already reserved or unavailable; do not retry")?;
    Ok(())
}
async fn reconcile(c: &Demo, db: &Connection, expected: u64) -> Result<Value> {
    let (cid, raw): (String, String) = db.query_row(
        "SELECT client_id,payload FROM attempt WHERE slot=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure(
        cid.len() == 29
            && cid.starts_with("taib-")
            && cid[5..].bytes().all(|b| b.is_ascii_hexdigit()),
        "journal client ID invalid",
    )?;
    let p: Value = serde_json::from_str(&raw)?;
    let profile = c.get("/v2/profile", "").await?;
    ensure(
        id(&profile["result"]["id"])? == expected,
        "account mismatch",
    )?;
    let r = c
        .get(&format!("/v2/orders/client_order_id/{cid}"), "")
        .await?;
    let r = &r["result"];
    let pid = id(&p["product_id"])?;
    ensure(
        r["client_order_id"] == cid
            && id(&r["product_id"])? == pid
            && id(&r["user_id"])? == expected
            && num(&r["size"])? == Decimal::ONE
            && r["side"] == p["side"]
            && r["reduce_only"] == false,
        "order identity mismatch",
    )?;
    let unfilled = num(&r["unfilled_size"])?;
    ensure(
        unfilled == Decimal::ZERO || unfilled == Decimal::ONE,
        "invalid fill count",
    )?;
    let filled = if unfilled == Decimal::ZERO { 1 } else { 0 };
    ensure(
        r["state"] == "cancelled" || (r["state"] == "closed" && filled == 1),
        "order not terminal",
    )?;
    let positions = c.get("/v2/positions/margined", "").await?;
    let orders = c.get("/v2/orders", QUERY).await?;
    let active = rows(&orders)?;
    let mut nonflat = Vec::new();
    for pos in rows(&positions)? {
        if num(&pos["size"])? != Decimal::ZERO {
            nonflat.push(pos);
        }
    }
    let state = if nonflat.is_empty() {
        ensure(active.is_empty(), "flat but active orders remain")?;
        "terminal_flat"
    } else {
        ensure(nonflat.len() == 1 && filled == 1, "unexpected exposure")?;
        let pos = nonflat[0];
        let long = p["side"] == "buy";
        ensure(
            id(&pos["product_id"])? == pid
                && num(&pos["size"])? == if long { Decimal::ONE } else { -Decimal::ONE },
            "position mismatch",
        )?;
        let liquidation = num(&pos["liquidation_price"])?;
        let planned = num(&p["bracket_stop_loss_price"])?;
        let mut protected = false;
        for o in active {
            if id(&o["product_id"])? == pid
                && o["reduce_only"] == true
                && o["side"] == if long { "sell" } else { "buy" }
                && num(&o["size"])? == Decimal::ONE
                && o["stop_order_type"] == "stop_loss_order"
                && o["stop_trigger_method"] == "mark_price"
                && (o["state"] == "open" || o["state"] == "pending")
            {
                let s = num(&o["stop_price"])?;
                protected |= if long {
                    s >= planned && s > liquidation
                } else {
                    s <= planned && s < liquidation
                };
            }
        }
        ensure(
            protected,
            "STOP NOT VERIFIED: inspect Demo position immediately",
        )?;
        "open_stop_verified"
    };
    db.execute("UPDATE attempt SET state=?1 WHERE slot=1", [state])?;
    Ok(
        json!({"status":state,"filled_lots":filled,"native_stop_verified":state=="open_stop_verified","take_profit_verified":false,"automatic_execution":false,"orders_enabled":false}),
    )
}

// Authenticated private notifications are not proof of fills. REST reconciliation
// remains authoritative; an empty or unattributed snapshot cannot authorize a write.
const PRIVATE_WS: &str = "wss://socket-ind.testnet.deltaex.org";

#[derive(Default)]
struct PrivateStatus {
    authenticated: bool,
    mask: u8,
    heartbeat_ns: u64,
    notifications: u64,
}

fn subscription_mask(v: &Value) -> Option<u8> {
    let mut mask = 0;
    for channel in v["channels"].as_array()? {
        if !channel["error"].is_null() {
            return None;
        }
        let base = match channel["name"].as_str()? {
            "margins" => {
                mask |= 16;
                continue;
            }
            "orders" => 0,
            "positions" => 2,
            "v2/user_trades" => 5,
            _ => continue,
        };
        for symbol in channel["symbols"].as_array()? {
            match symbol.as_str() {
                Some("BTCUSD") => mask |= 1 << base,
                Some("ETHUSD") => mask |= 1 << (base + 1),
                _ => return None,
            }
        }
    }
    Some(mask)
}

impl PrivateStatus {
    fn message(&mut self, v: &Value, now: u64, expected: u64) -> Result<bool> {
        ensure(
            v["type"] != "error" && v["action"] != "error" && v["success"] != false,
            "private WS error",
        )?;
        if v["type"] == "key-auth" {
            ensure(
                !self.authenticated && v["success"] == true && v["status_code"] == 200,
                "private WS auth rejected",
            )?;
            self.authenticated = true;
            return Ok(true);
        }
        ensure(self.authenticated, "private WS not authenticated")?;
        match v["type"].as_str() {
            Some("heartbeat") => self.heartbeat_ns = now,
            Some("subscriptions") => {
                self.mask |= subscription_mask(v).ok_or("invalid subscription ack")?
            }
            Some("orders" | "positions" | "margins" | "v2/user_trades" | "user_trades") => {
                // Identity, if present, must agree with the verified REST profile.
                if !v["user_id"].is_null() {
                    ensure(
                        id(&v["user_id"])? == expected,
                        "notification identity mismatch",
                    )?;
                }
                if let Some(rows) = v["result"].as_array() {
                    for row in rows {
                        if !row["user_id"].is_null() {
                            ensure(
                                id(&row["user_id"])? == expected,
                                "snapshot identity mismatch",
                            )?;
                        }
                    }
                }
                self.notifications = self.notifications.saturating_add(1);
            }
            _ => {}
        }
        Ok(false)
    }
    fn transport_ready(&self, now: u64) -> bool {
        self.authenticated && self.mask == 127 && fresh(now, self.heartbeat_ns, 35 * NS)
    }
}

fn private_report(dir: &Path, s: &PrivateStatus, rest: &str) -> Result<()> {
    let now = memory::clock_ns()?;
    let path = dir.join("demo-private-status.json");
    let tmp = dir.join(format!(".demo-private-{}.tmp", std::process::id()));
    std::fs::write(
        &tmp,
        serde_json::to_vec(&json!({
            "generated_ns":now,"authenticated":s.authenticated,
            "subscription_mask":s.mask,"transport_ready":s.transport_ready(now),
            "notifications":s.notifications,"rest_reconciliation":rest,
            "ws_order_state_verified":false,"orders_enabled":false,
        }))?,
    )?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

async fn private_monitor(c: &Demo, dir: &Path, expected: u64) -> Result<Value> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        connect_async_with_config,
        tungstenite::{Message, protocol::WebSocketConfig},
    };
    ensure(
        env_is("AI_DEMO_PRIVATE_WS", "true"),
        "private monitor disabled",
    )?;
    ensure(
        !env_is("AI_DEMO_WRITE", "YES"),
        "private monitor must use read-only configuration",
    )?;
    std::fs::create_dir_all(dir)?;
    let db_path = dir.join("demo-smoke.sqlite3");
    let mut backoff = 1_u64;
    loop {
        let mut status = PrivateStatus::default();
        let mut rest = "unverified";
        private_report(dir, &status, rest)?;
        // A fresh authenticated identity check is required before each connection.
        let identity = async {
            let prefs = c.get("/v2/users/trading_preferences", "").await?;
            let p = c.get("/v2/profile", "").await?;
            profile(&prefs["result"], &p["result"], expected)
        }
        .await;
        if identity.is_ok() {
            let config = WebSocketConfig::default()
                .max_message_size(Some(1_048_576))
                .max_frame_size(Some(1_048_576));
            if let Ok(Ok((mut ws, _))) = tokio::time::timeout(
                Duration::from_secs(10),
                connect_async_with_config(PRIVATE_WS, Some(config), true),
            )
            .await
            {
                let stamp = memory::clock_ns()? / NS;
                let auth = json!({"type":"key-auth","payload":{"api-key":c.key,"timestamp":stamp,"signature":sign(&c.secret,"GET",&stamp.to_string(),"/live","","")}});
                if ws
                    .send(Message::Text(auth.to_string().into()))
                    .await
                    .is_ok()
                {
                    let mut timer = tokio::time::interval(Duration::from_secs(5));
                    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    let connected = std::time::Instant::now();
                    let mut last_checked = 0;
                    let mut last_notifications = 0;
                    loop {
                        tokio::select! {
                            _=timer.tick()=>{
                                let now=memory::clock_ns()?;
                                if connected.elapsed()>Duration::from_secs(40)&&!status.transport_ready(now){break;}
                                if status.transport_ready(now){
                                    backoff=1;
                                    // Bounded read-only reconciliation, on notification or periodic check.
                                    if now.saturating_sub(last_checked)>=5*NS && (last_notifications!=status.notifications||now.saturating_sub(last_checked)>=30*NS){
                                        last_checked=now;last_notifications=status.notifications;
                                        rest=if db_path.is_file(){
                                            match journal(&db_path){
                                                Ok(db)=>match tokio::time::timeout(Duration::from_secs(10),reconcile(c,&db,expected)).await{
                                                    Ok(Ok(v)) if v["status"]=="terminal_flat"=>"terminal_flat",
                                                    Ok(Ok(v)) if v["status"]=="open_stop_verified"=>"open_stop_verified",
                                                    _=>"unverified",
                                                },
                                                Err(_)=>"unverified",
                                            }
                                        }else{"no_local_attempt"};
                                    }
                                }else{rest="unverified";}
                                private_report(dir,&status,rest)?;
                            }
                            msg=ws.next()=>{
                                let Some(Ok(msg))=msg else{break;};
                                match msg{
                                    Message::Text(raw)=>{
                                        let Ok(v)=serde_json::from_str::<Value>(&raw)else{break;};
                                        match status.message(&v,memory::clock_ns()?,expected){
                                            Ok(true)=>{
                                                let sub=json!({"type":"subscribe","payload":{"channels":[
                                                    {"name":"orders","symbols":["BTCUSD","ETHUSD"]},
                                                    {"name":"positions","symbols":["BTCUSD","ETHUSD"]},
                                                    {"name":"margins"},
                                                    {"name":"v2/user_trades","symbols":["BTCUSD","ETHUSD"]}
                                                ]}});
                                                if ws.send(Message::Text(sub.to_string().into())).await.is_err()||ws.send(Message::Text(r#"{"type":"enable_heartbeat"}"#.into())).await.is_err(){break;}
                                            }
                                            Ok(false)=>{},
                                            Err(_)=>break,
                                        }
                                    }
                                    Message::Ping(p)=>{if ws.send(Message::Pong(p)).await.is_err(){break;}}
                                    Message::Close(_)=>break,
                                    _=>{}
                                }
                            }
                        }
                    }
                }
            }
        }
        private_report(dir, &PrivateStatus::default(), "unverified")?;
        eprintln!("DEMO_PRIVATE disconnected; reconciliation unavailable");
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(300);
    }
}

pub async fn run(args: &[String]) -> Result<Value> {
    ensure(env_is("AI_DEMO_ENABLED", "true"), "Demo adapter disabled")?;
    let config = Config::from_env()?;
    let expected = std::env::var("EXPECTED_DELTA_DEMO_ACCOUNT_ID")?.parse::<u64>()?;
    let main = std::env::var("EXCLUDED_DELTA_MAIN_ACCOUNT_ID")?.parse::<u64>()?;
    let other = std::env::var("EXCLUDED_DELTA_OTHER_ACCOUNT_ID")?.parse::<u64>()?;
    ensure(
        expected > 0
            && main > 0
            && other > 0
            && expected != main
            && expected != other
            && main != other,
        "account identity collision",
    )?;
    let c = Demo::new(
        &std::env::var("DELTA_DEMO_BASE_URL")?,
        std::env::var("DELTA_DEMO_API_KEY")?,
        std::env::var("DELTA_DEMO_API_SECRET")?,
    )?;
    let db_path = config.state_dir.join("demo-smoke.sqlite3");
    match args{
        [cmd] if cmd=="monitor"=>private_monitor(&c,&config.state_dir,expected).await,
        [cmd] if cmd=="reconcile"=>{ensure(db_path.is_file(),"journal missing")?;reconcile(&c,&journal(&db_path)?,expected).await}
        [cmd,symbol] if cmd=="preflight"=>{
            contract(symbol)?;preflight(&c,expected,symbol).await?;
            Ok(json!({"status":"account_checks_passed","symbol":symbol,"isolated":true,"flat":true,"leverage":1,"orders_enabled":false,"automatic_execution":false}))
        }
        [cmd,symbol,decision] if cmd=="preview"||cmd=="submit-once"=>{
            contract(symbol)?;
            let decision:i64=decision.parse()?;ensure(decision>0,"invalid decision ID")?;
            let a=preflight(&c,expected,symbol).await?;
            let m=Memory::open_read_only(&config.state_dir.join("ai-memory.sqlite3"))?;
            let (ctx,p,completed)=m.accepted(decision)?;
            let now=memory::clock_ns()?;
            ensure(ctx.symbol==*symbol&&ctx.observed_ns<=completed&&completed<now&&fresh(now,ctx.observed_ns,120*NS),"decision stale or invalid")?;
            let b=book(&c,symbol).await?;
            let hash=digest::digest(&digest::SHA256,format!("{expected}:{decision}").as_bytes());
            let cid=format!("taib-{}",hash.as_ref()[..12].iter().map(|b|format!("{b:02x}")).collect::<String>());
            let payload=prepare(&ctx,&p,&a,&b,&cid,memory::clock_ns()?)?;
            if cmd=="preview"{return Ok(json!({"status":"preview_only","payload":payload,"orders_enabled":false}));}
            ensure(env_is("AI_DEMO_WRITE","YES")&&env_is("AI_DEMO_MANUAL_CONFIRM","I_ACCEPT_ONE_DEMO_ORDER")&&env_is("AI_DEMO_EXCLUSIVE_ACCOUNT","YES"),"manual exclusive Demo authorization required")?;
            let db=journal(&db_path)?;
            reserve(&db,decision,&payload)?;
            ensure(fresh(memory::clock_ns()?,b.at,5*NS),"quote expired after reservation; do not retry")?;
            let ack=c.request(Method::POST,"/v2/orders","",Some(&payload)).await?;
            ensure(ack["result"]["client_order_id"]==cid&&id(&ack["result"]["product_id"])?==a.pid,"ack identity unverified")?;
            db.execute("UPDATE attempt SET state='acknowledged_not_reconciled' WHERE slot=1",[])?;
            Ok(json!({"status":"acknowledged_not_reconciled","client_order_id":cid,"orders_enabled":false}))
        }
        _=>Err("usage: delta_demo preflight SYMBOL | preview SYMBOL DECISION_ID | submit-once SYMBOL DECISION_ID | reconcile | monitor".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signature_and_profile() {
        assert_eq!(
            sign(
                "key",
                "The quick brown fox jumps over the lazy dog",
                "",
                "",
                "",
                ""
            ),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        let p = json!({"user_id":2,"default_auto_topup":false});
        let q = json!({"id":2,"margin_mode":"isolated"});
        assert!(profile(&p, &q, 2).is_ok());
        assert!(profile(&p, &q, 3).is_err());
        assert!(
            Demo::new(
                "https://api.india.delta.exchange",
                "key".into(),
                "secret".into()
            )
            .is_err()
        );
    }
    #[test]
    fn private_notifications_require_auth_and_fresh_heartbeat() {
        let mut status = PrivateStatus::default();
        let now = 100 * NS;
        assert!(
            status
                .message(&json!({"type":"heartbeat"}), now, 2)
                .is_err()
        );
        assert!(
            status
                .message(
                    &json!({"type":"key-auth","success":true,"status_code":200}),
                    now,
                    2
                )
                .unwrap()
        );
        let ack = json!({"type":"subscriptions","channels":[{"name":"orders","symbols":["BTCUSD","ETHUSD"]},{"name":"positions","symbols":["BTCUSD","ETHUSD"]},{"name":"margins"},{"name":"v2/user_trades","symbols":["BTCUSD","ETHUSD"]}]});
        status.message(&ack, now, 2).unwrap();
        assert!(!status.transport_ready(now));
        status
            .message(&json!({"type":"heartbeat"}), now, 2)
            .unwrap();
        assert!(status.transport_ready(now));
        assert!(!status.transport_ready(now + 36 * NS));
        assert!(
            status
                .message(&json!({"type":"orders","user_id":3}), now, 2)
                .is_err()
        );
    }

    #[test]
    fn persistent_reservation_and_risk() {
        let db = journal(Path::new(":memory:")).unwrap();
        let now = 100 * NS;
        let ctx = Context {
            symbol: "BTCUSD".into(),
            source: "delta".into(),
            observed_ns: now - 1,
            price: 50000.0,
            frames: vec![],
            position: Position::Flat,
        };
        let p = Proposal {
            action: Action::Long,
            entry: Some(50005.0),
            stop: Some(49500.0),
            target: Some(51200.0),
            reason: "fixture".into(),
        };
        let a = Account {
            pid: 12,
            tick: d(".1"),
            available: d("100"),
            fee: d(".00059"),
        };
        let mut b = Book {
            bid: d("50000"),
            ask: d("50005"),
            mark: d("50002"),
            at: now - 1,
        };
        let order = prepare(&ctx, &p, &a, &b, "taib-aaaaaaaaaaaaaaaaaaaaaaaa", now).unwrap();
        assert_eq!(order["size"], 1);
        reserve(&db, 1, &order).unwrap();
        assert!(reserve(&db, 1, &order).is_err());
        b.at = 1;
        assert!(prepare(&ctx, &p, &a, &b, "taib-aaaaaaaaaaaaaaaaaaaaaaaa", now).is_err());
    }
}
