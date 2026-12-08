# M2: existing collector and market intelligence

M1 locked verification: run 48068274773, lock commit 877c17f, merged PR #1. No VPS benchmark yet.

## Read-only bridge

Existing source: rajkumar0rk/BTC-Market-Data-Collector, collector.py Store.emit and periodic_health, redundancy.py Coverage. The deployed source uses --live-only and compressed raw files, so no assumption of a live candle REST API or completed candle history.

Run locally on the same host, using a user with read access to the collector directory:
```sh
python3 bridge/collector_bridge.py --collector-root /var/lib/btc-market-data --state-dir ./state
cargo run --locked
curl http://127.0.0.1:8787/market/BTCUSD
```
Optional separate ETH observer: --symbol ETHUSD (eth_delta). Explicit backup lane allowed; no automatic source switching or cross-lane merging in M2. XAUT is not provided by the inspected collector. No separate WebSocket, no duplicate raw history, no changes to the collector repo, no daemon activation.

The Python standard-library adapter incrementally reads existing gzip segments; Python is already used by the collector. Rust remains the app backend. Memory is bounded by compressed/expanded chunk caps, line cap, 60 closed bars per timeframe and at most one incomplete group per frame. Only one compact atomic JSON snapshot per symbol is persisted. No historical archive backfill at startup; starts at newest current segment. Runtime CPU and ability to keep up with actual collector throughput are not benchmarked. Gzip data before seal is provisional, not independently hash-verified. Collector status is sampled, not proof of complete trade capture. No live order-book reconstruction or inferred volume/OI from raw messages. Current book health is taken from collector coverage; no executable quote claims.

Features: locally received public-trade OHLC, aligned closed 1/5/15/60/240 minute bars, bounded-window EMA20/50, RSI14, ATR14 and EMA trend. Indicators are null until warm; bounded reseeding differs from full-history EMA/Wilder. No partial startup bar, no zero/forward-fill on gaps, reset on recorded disconnect/invalid window/run change. After gaps or restart, 4h EMA50 needs 50 closed 4h bars; historical warmup is deferred. HTTP returns 503 on missing/stale/unhealthy data; 200 means fresh observations, NOT all indicators ready or trade readiness. /readyz remains 503, all order and paid AI paths absent.

Acceptance: locked Rust checks, bridge fixture tests, API stale-data tests and no collector writes; real VPS read-only integration, warmup and throughput verification are deferred until deployment access. Do not equate CI fixture success with production data validation.
