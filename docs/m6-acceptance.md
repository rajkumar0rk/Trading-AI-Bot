# M6 — Persistent AI memory and offline learning groundwork

M5 accepted at code level: CI 48074219674, merged PR #5. Real AI connectivity remains unverified.

- Separate SQLite ai-memory.sqlite3 stores market snapshot context, decision lifecycle, independent provider/model proposals and terminal agreement/disagreement/stale/failure. Started attempts are recorded before outbound calls; crashes leave explicit pending rows. Duplicate symbol/snapshot attempts rejected. No raw prompts, credentials or provider error payloads.
- Compact seven-day per-symbol counts retrieved strictly before current observation; both analysts receive the same numeric summary. No free-text memory is injected. Counts are descriptive, not a performance signal.
- Manual paper outcome importer links one operator-supplied hypothetical outcome to an agreed entry, requires causal times and explicit fees (including GST) and signed funding cost. Quantity in base asset units, fill prices in USD; slippage is reflected only if supplied fill prices already include it. No maker fill inference, live reconciliation or fabricated data. Manual imports unverified; never feed them to live prompts.
- Chronological report groups earlier outcomes closed before supplied split and later decisions observed on/after split, excludes crossing trades, filters by recorded/as-of time, computes net PNL, fees, funding, wins/losses and profit factor. A 30-trade minimum in each bucket is a descriptive sample threshold, not statistical validation. Split is retrospective, not proof of true out-of-sample performance. No automatic prompt/risk/strategy changes, no model training, no strategy promotion. Actual learning experiments depend on M7/M8 execution and reproducible replay.
- Memory database is append-only except terminal updates. Bounded prompt/read sizes; database retention and dashboard paging need M9. Pending rows are retained for audit, no automatic retry. Files contain research data: keep local and protect permissions.

## Offline CLI

```sh
cargo run --locked --example memory_review -- review BTCUSD SPLIT_EPOCH_NS
cargo run --locked --example memory_review -- import-paper /secure/outcome.json
```

Input schema: decision_id, opened_ns, closed_ns, entry_fill, exit_fill, quantity, fees_usd, funding_cost_usd. Timestamps UTC Unix nanoseconds. No sample trades inserted into live state. Manual CLI only. M5 manual research now stores memory automatically when explicitly enabled; main server still makes no automatic AI requests.

Acceptance: locked CI default and AI features, causal history, duplicate handling, two-provider record validation, cost arithmetic and chronological split fixtures. Real paper performance and independent validation not yet available.
