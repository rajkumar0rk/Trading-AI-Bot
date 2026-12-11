# Rust-only runtime
The external historical collector is not modified. The application now connects to Delta's documented production public WebSocket for trades and checksum-verified ob_updates. No private or write credentials are used by this worker. This replaces archive tailing; historical replay still accepts recorded JSONL with M6 decisions. Native market and paper modes use the same quote engine. Receive-time bars are bounded and reset on gaps; no archive warmup. Fresh exchange timestamps required. Reconnect with backoff, including 429. Observe and paper services conflict to prevent duplicate sockets and snapshot writers. Paper mode processes one symbol/account, synchronous SQLite remains a latency cost. No automatic AI dispatch or authenticated private WS yet. The prior M2/M8/M9/M10 acceptance docs describe historical implementations and commands; use this guide instead.
```sh
cargo run --locked --bin market_worker -- observe BTCUSD
PAPER_SIM_ENABLED=true cargo run --locked --bin market_worker -- paper BTCUSD config/paper-risk.example.json
AI_DEMO_ENABLED=true cargo run --locked --bin delta_demo -- preflight BTCUSD
```
Requires existing state and independently verified Demo credentials for Demo commands. The native Demo adapter remains manual only, uses persistent HTTP client, fixed testnet URL, no retries/redirects, and a one-shot journal. No orders submitted by CI. Live runtime, actual latency, API access and deployment remain unverified. Static dashboard remains HTML/CSS/JS and shell scripts remain operational packaging.
