//! Native public WebSocket market intelligence and paper quotes.
use crate::{memory, quota::Result, replay::Input, risk::Quote};
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    time::Duration,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub const PUBLIC: &str = "wss://public-socket.india.delta.exchange";
const NS: u64 = 1_000_000_000;
const MINUTE: u64 = 60 * NS;
const FRAMES: [u64; 5] = [1, 5, 15, 60, 240];

fn numeric(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite() && *x > 0.0)
}
fn integer(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0_u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

#[derive(Default)]
struct Book {
    asks: BTreeMap<Decimal, (String, String)>,
    bids: BTreeMap<Decimal, (String, String)>,
    seq: Option<u64>,
    continuous: bool,
}
impl Book {
    fn levels(map: &mut BTreeMap<Decimal, (String, String)>, v: &Value) -> Result<()> {
        for row in v.as_array().ok_or("invalid levels")? {
            let row = row
                .as_array()
                .filter(|r| r.len() == 2)
                .ok_or("invalid level")?;
            let p = row[0].as_str().ok_or("price not string")?;
            let s = row[1].as_str().ok_or("size not string")?;
            let price: Decimal = p.parse()?;
            let size: Decimal = s.parse()?;
            if price <= Decimal::ZERO || size < Decimal::ZERO {
                return Err("invalid level values".into());
            }
            if size == Decimal::ZERO {
                map.remove(&price);
            } else {
                map.insert(price, (p.into(), s.into()));
            }
            if map.len() > 10000 {
                return Err("book level limit".into());
            }
        }
        Ok(())
    }
    fn update(&mut self, v: &Value, symbol: &str) -> Result<(f64, f64, bool)> {
        if v["sy"] != symbol {
            return Err("book symbol mismatch".into());
        }
        let seq = integer(&v["seq"]).ok_or("missing sequence")?;
        let snapshot = v["action"] == "snapshot";
        if snapshot {
            *self = Self::default();
        } else if v["action"] != "update" || self.seq.and_then(|x| x.checked_add(1)) != Some(seq) {
            return Err("book gap".into());
        }
        Self::levels(&mut self.asks, &v["a"])?;
        Self::levels(&mut self.bids, &v["b"])?;
        let ask = self.asks.first_key_value().ok_or("empty asks")?.0;
        let bid = self.bids.last_key_value().ok_or("empty bids")?.0;
        if bid >= ask {
            return Err("crossed book".into());
        }
        let fmt = |rows: Vec<&(String, String)>| {
            rows.into_iter()
                .map(|(p, s)| format!("{p}:{s}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let checksum = format!(
            "{}|{}",
            fmt(self.asks.values().take(10).collect()),
            fmt(self.bids.values().rev().take(10).collect())
        );
        if integer(&v["cs"]) != Some(u64::from(crc32(checksum.as_bytes()))) {
            return Err("book CRC mismatch".into());
        }
        let (bid, ask) = (bid.to_string().parse()?, ask.to_string().parse()?);
        let continuous = self.continuous;
        self.seq = Some(seq);
        self.continuous = true;
        Ok((bid, ask, continuous))
    }
}

#[derive(Clone, Copy)]
struct Candle {
    minute: u64,
    high: f64,
    low: f64,
    close: f64,
}
struct Frame {
    minutes: u64,
    bars: VecDeque<Candle>,
    pending: Option<(u64, Candle)>,
}
impl Frame {
    fn new(minutes: u64) -> Self {
        Self {
            minutes,
            bars: VecDeque::with_capacity(60),
            pending: None,
        }
    }
    fn add(&mut self, c: Candle) {
        if c.minute.is_multiple_of(self.minutes) {
            self.pending = Some((c.minute, c));
        }
        if let Some((start, b)) = &mut self.pending {
            if c.minute >= *start + self.minutes {
                self.pending = None;
                return;
            }
            b.high = b.high.max(c.high);
            b.low = b.low.min(c.low);
            b.close = c.close;
            b.minute = c.minute;
            if c.minute + 1 == *start + self.minutes {
                if self.bars.len() == 60 {
                    self.bars.pop_front();
                }
                self.bars.push_back(*b);
                self.pending = None;
            }
        }
    }
    fn features(&self) -> Value {
        let closes: Vec<f64> = self.bars.iter().map(|b| b.close).collect();
        let changes: Vec<f64> = closes.windows(2).map(|w| w[1] - w[0]).collect();
        let up = wilder(&changes.iter().map(|x| x.max(0.0)).collect::<Vec<_>>(), 14);
        let down = wilder(
            &changes.iter().map(|x| (-x).max(0.0)).collect::<Vec<_>>(),
            14,
        );
        let rsi = up.zip(down).map(|(u, d)| {
            if d == 0.0 {
                if u == 0.0 { 50.0 } else { 100.0 }
            } else {
                100.0 - 100.0 / (1.0 + u / d)
            }
        });
        let ranges: Vec<f64> = self
            .bars
            .iter()
            .zip(self.bars.iter().skip(1))
            .map(|(a, b)| {
                (b.high - b.low)
                    .max((b.high - a.close).abs())
                    .max((b.low - a.close).abs())
            })
            .collect();
        let e20 = ema(&closes, 20);
        let e50 = ema(&closes, 50);
        let trend = e20.zip(e50).map(|(a, b)| {
            if a > b {
                "bullish"
            } else if a < b {
                "bearish"
            } else {
                "flat"
            }
        });
        json!({"minutes":self.minutes,"closed_bars":self.bars.len(),
            "last_close_ns":self.bars.back().map(|b|(b.minute+1)*MINUTE),
            "ema20":e20,"ema50":e50,"rsi14":rsi,"atr14":wilder(&ranges,14),"trend":trend})
    }
}
fn smooth(values: &[f64], n: usize, alpha: f64) -> Option<f64> {
    if values.len() < n {
        return None;
    }
    let mut v = values[..n].iter().sum::<f64>() / n as f64;
    for x in &values[n..] {
        v += alpha * (x - v);
    }
    Some(v)
}
fn ema(v: &[f64], n: usize) -> Option<f64> {
    smooth(v, n, 2.0 / (n as f64 + 1.0))
}
fn wilder(v: &[f64], n: usize) -> Option<f64> {
    smooth(v, n, 1.0 / n as f64)
}

pub struct Market {
    symbol: String,
    frames: Vec<Frame>,
    candle: Option<Candle>,
    first_partial: bool,
    last_trade: u64,
    last_event: u64,
    price: Option<f64>,
    book: Book,
    last_quote: u64,
}
impl Market {
    pub fn new(symbol: &str) -> Result<Self> {
        if !matches!(symbol, "BTCUSD" | "ETHUSD") {
            return Err("unsupported symbol".into());
        }
        Ok(Self {
            symbol: symbol.into(),
            frames: FRAMES.into_iter().map(Frame::new).collect(),
            candle: None,
            first_partial: true,
            last_trade: 0,
            last_event: 0,
            price: None,
            book: Book::default(),
            last_quote: 0,
        })
    }
    fn reset(&mut self) {
        *self = Self::new(&self.symbol).expect("validated symbol");
    }
    fn trade(&mut self, price: f64, stamp: u64) {
        let minute = stamp / MINUTE;
        if let Some(c) = self.candle {
            if minute > c.minute {
                if minute != c.minute + 1 {
                    self.frames = FRAMES.into_iter().map(Frame::new).collect();
                    self.first_partial = true;
                } else {
                    if !self.first_partial {
                        for f in &mut self.frames {
                            f.add(c);
                        }
                    }
                    self.first_partial = false;
                }
                self.candle = None;
            }
        }
        let c = self.candle.get_or_insert(Candle {
            minute,
            high: price,
            low: price,
            close: price,
        });
        c.high = c.high.max(price);
        c.low = c.low.min(price);
        c.close = price;
        self.price = Some(price);
        self.last_trade = stamp;
    }
    pub fn ingest(&mut self, v: &Value, now: u64) -> Result<Option<Input>> {
        self.last_event = now;
        match v["type"].as_str() {
            Some("trades") => {
                if v["sy"] != self.symbol {
                    return Err("trade symbol mismatch".into());
                }
                let ts = integer(&v["ts"])
                    .and_then(|t| t.checked_mul(1000))
                    .ok_or("trade timestamp missing")?;
                if ts > now || now - ts > 5 * NS || now < self.last_trade {
                    return Err("stale or unordered trade".into());
                }
                self.trade(numeric(&v["p"]).ok_or("invalid trade")?, now);
            }
            Some("ob_updates") => {
                let ts = integer(&v["ts"])
                    .and_then(|t| t.checked_mul(1000))
                    .ok_or("book timestamp missing")?;
                if ts > now || now - ts > 5 * NS || now <= self.last_quote {
                    return Err("stale or unordered book".into());
                }
                let (bid, ask, continuous) = self.book.update(v, &self.symbol)?;
                self.last_quote = now;
                return Ok(Some(Input {
                    quote: Quote {
                        symbol: self.symbol.clone(),
                        observed_ns: now,
                        bid,
                        ask,
                        decision_id: None,
                    },
                    continuous,
                }));
            }
            Some("error") => return Err("WebSocket error".into()),
            Some("subscriptions") if v.get("error").is_some() => {
                return Err("subscription error".into());
            }
            _ => {}
        }
        Ok(None)
    }
    pub fn snapshot(&self, now: u64) -> Value {
        let fresh = self.last_trade > 0
            && now
                .checked_sub(self.last_trade)
                .is_some_and(|x| x <= 15 * NS)
            && now
                .checked_sub(self.last_quote)
                .is_some_and(|x| self.last_quote > 0 && x <= 5 * NS);
        let source = if self.symbol == "BTCUSD" {
            "delta"
        } else {
            "eth_delta"
        };
        json!({"schema":1,"symbol":self.symbol,"source":source,"transport":"native_public_ws",
            "generated_ns":now,"collector_status_ns":self.last_event,"last_trade_ns":self.last_trade,
            "status":if fresh{"observing"}else{"unavailable"},"price":if fresh{self.price}else{None},
            "frames":self.frames.iter().map(Frame::features).collect::<Vec<_>>()})
    }
}
fn publish(dir: &Path, market: &Market) -> Result<()> {
    let now = memory::clock_ns()?;
    let path = dir.join(format!("market-{}.json", market.symbol));
    let tmp = dir.join(format!(
        ".market-{}-{}.tmp",
        market.symbol,
        std::process::id()
    ));
    std::fs::write(&tmp, serde_json::to_vec(&market.snapshot(now))?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// One socket per symbol, reconnect on gap. No credentials or order routing.
/// Synchronous callback used only for existing paper state; no AI calls here.
pub async fn run(
    dir: &Path,
    symbol: &str,
    mut on_quote: impl FnMut(Input) -> Result<()>,
) -> Result<()> {
    let mut market = Market::new(symbol)?;
    std::fs::create_dir_all(dir)?;
    let mut backoff = 1_u64;
    loop {
        market.reset();
        publish(dir, &market)?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(2 * 1024 * 1024))
            .max_frame_size(Some(2 * 1024 * 1024));
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            connect_async_with_config(PUBLIC, Some(config), true),
        )
        .await;
        match result {
            Ok(Ok((mut ws, _))) => {
                let sub = json!({"type":"subscribe","payload":{"channels":[{"name":"trades","symbols":[symbol]},{"name":"ob_updates","symbols":[symbol]}]}});
                if ws.send(Message::Text(sub.to_string().into())).await.is_ok()
                    && ws
                        .send(Message::Text(r#"{"type":"enable_heartbeat"}"#.into()))
                        .await
                        .is_ok()
                {
                    let mut tick = tokio::time::interval(Duration::from_secs(1));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    let connected = std::time::Instant::now();
                    loop {
                        tokio::select! {
                            _=tick.tick()=>{
                                publish(dir,&market)?;
                                let now=memory::clock_ns()?;
                                if market.last_event==0 {
                                    if connected.elapsed()>Duration::from_secs(10){break;}
                                }else if now.saturating_sub(market.last_event)>10*NS {break;}
                                if market.last_quote!=0 && now.saturating_sub(market.last_quote)>10*NS{break;}
                            }
                            msg=ws.next()=>{
                                let Some(Ok(msg))=msg else{break;};
                                match msg {
                                    Message::Text(raw)=>{
                                        let Ok(v)=serde_json::from_str::<Value>(&raw)else{break;};
                                        match market.ingest(&v,memory::clock_ns()?) {
                                            Ok(Some(q))=>{backoff=1;on_quote(q)?;}
                                            Ok(None)=>{}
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
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response)))
                if response.status().as_u16() == 429 =>
            {
                backoff = 300;
            }
            _ => {}
        }
        market.reset();
        publish(dir, &market)?;
        eprintln!("PUBLIC_FEED disconnected; no synthetic quotes");
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(300);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc_and_sequence() {
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
        let mut b = Book::default();
        let mut v = json!({"sy":"BTCUSD","action":"snapshot","seq":1,"a":[["100.05","1"]],"b":[["100","2"]],"cs":crc32(b"100.05:1|100:2")});
        assert_eq!(b.update(&v, "BTCUSD").unwrap(), (100.0, 100.05, false));
        v["action"] = json!("update");
        v["seq"] = json!(2);
        assert!(b.update(&v, "BTCUSD").unwrap().2);
        v["seq"] = json!(4);
        assert!(b.update(&v, "BTCUSD").is_err());
    }
    #[test]
    fn closed_bars_and_gap() {
        let mut m = Market::new("BTCUSD").unwrap();
        for minute in 1..=22 {
            m.trade(100.0 + minute as f64, minute * MINUTE);
        }
        assert_eq!(m.frames[0].bars.len(), 20);
        assert_eq!(m.frames[0].features()["ema20"], json!(111.5));
        m.trade(150.0, 24 * MINUTE);
        assert!(m.frames[0].bars.is_empty());
    }
}
