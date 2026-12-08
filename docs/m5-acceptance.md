# M5 — AI tools, proposals and independent verification

M4 merged PR #4 after successful CI run 48072484803. The M5 main server continues dry-run monitoring; no automatic outbound AI requests or orders.

- Bounded read-only JSON tool protocol: get_market, get_indicators (1/5/15/60/240m), get_position. Other recognized tools return explicit unavailable (raw candles, order book, OI, trade history, verified costs). M2 has not supplied these. This is a JSON protocol over Rig completion, not native function calling. At most one tool response and two requests per analyst.
- Two separate provider selections from the M4 configured allowlist, each sees the same initial snapshot and not the other's proposal. Provider independence does not establish model independence or predictive accuracy. If insufficient quota, invalid JSON, unsupported action, stale data or provider failure, no executable result.
- Strict JSON action schema: long, short, wait, hold, exit, adjust_stop, adjust_target. Absolute price levels; directional validation, no stop widening. Entry within 1% of snapshot price; both proposals agree in direction and levels within 0.1% of reference price. These are tentative engineering defaults, not optimized strategy settings. No deterministic position sizing/margin/fee assessment until M7; all reports executable=false.
- Manual CLI uses a hypothetical flat paper position. Open position action logic is unit-tested, not connected to account state. No live orders or real account data.
- Snapshot fresh on start and finish; same source, maximum 120s analysis lifetime and 0.2% price drift. All provider calls reserve against M4 quota, 30s caller timeout, 1024 output token cap, input byte length + 2048 token reservation, maximum four model calls. Missing/overrun usage rejects result, reservation is retained. No application retries; underlying transport retries and account quotas remain unverified. No automatic provider fallback after a failed call. A second request for a tool uses the same selected provider.
- No provider response text printed except validated proposal reason in manual report; no keys or raw errors. Audit/memory persistence beyond quota ledger deferred to M6. Event-to-AI automatic dispatch remains disabled pending real free-tier verification, retry review, and risk gate.

## Manual opt-in paper analysis

Run only on a verified non-billing account; at least two providers configured with sufficient budget in AI_QUOTA_FILE and corresponding API credentials in secure environment. Example policy from M4 must be adjusted to actual account limits. Never commit keys.

```sh
export AI_DECISION_ENABLED=true AI_FREE_TIER_CONFIRMED=true AI_PAID_FALLBACK=false
cargo run --locked --features ai-rig --example ai_decision -- BTCUSD
```

Requires a fresh M2 snapshot in STATE_DIR. CI never calls external AI or requires credentials. Acceptance: locked builds/lint, default-disabled checks, strict parser, tool bounds, long/short validation, open-position actions and consensus fixtures. Live provider compatibility and automated event dispatch are not verified.
