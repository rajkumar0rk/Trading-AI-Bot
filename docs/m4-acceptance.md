# M4 — Persistent quota manager and local event triggers

M3 merged PR #3 after successful CI 48070850830. Provider credentials and real free-tier billing remain unverified.

## Quota policy

Explicit JSON policy required for the manual M3 probe. Example at config/ai-quota.example.json is a conservative **local** budget, NOT a published or verified provider entitlement. Gemini remains unconfigured until its actual account limits are known. Lower the example limits to match all provider/account constraints. Use one shared state directory and dedicated credentials; other apps using the same account are outside the ledger.

SQLite ai-quota.sqlite3: atomic immediate transaction before outbound call; rolling 60-second and 24-hour provider aggregate and model request/token limits. Routine requests cannot spend reserved daily capacity; future position-review priority can. Configured model ordering supports selection of the first eligible free candidate. No eligible candidate -> no reservation. No automatic provider request or retry. Failed/missing usage retains the reservation, recorded usage is never charged below estimate, overrun triggers 24-hour provider cooldown, other failed/unknown results trigger 60-second cooldown. Crash leaves charged reservation. Backwards clock fails closed. The ledger is local, not an authoritative provider counter. No account-quota bypass, paid fallback or reset on restart. Manual probes reserve 2048 tokens before making the fixed 512-output-token request; actual provider tokenization, internal HTTP retries/redirects, remote usage after timeout and provider reset semantics need further validation before automatic calls. No guaranteed zero cost if operator falsely confirms billing status.

## Trigger monitor

Set AI_TRIGGER_MONITOR=true to run the main process local dry-run worker every 5s. Reads M2 snapshots only and emits JSON candidates to stderr. 15-minute routine review, 0.25% price movement relative to last emitted candidate, confirmed 15m trend change or RSI crossing 30/70; global per-symbol cooldown 60s. Persistent SQLite anchor prevents duplicate analysis after restart. Stale/invalid snapshots rejected. No position engine yet; the pure evaluator supports 5-minute open-position review when a verified position is provided; live worker always uses false. No OI/order-flow triggers until M2 data availability is extended. Thresholds are proposed defaults, not trading signals. No AI calls, no order submission, no VPS changes. Candidate delivery is dry-run only; durable dispatch queue and actual orchestration are M5 work.

## Acceptance

Locked Rust and AI-feature compilation, formatting, lint, regression tests, unit tests for aggregate/model cap, fallback, reserve, missing usage, overrun, clock regression, stale and duplicate event filtering, cooldown and position review. Real credentials, actual quota/header and retry validation, VPS resource benchmark and actual market trigger frequency remain unverified. Automatic AI execution stays disabled.
