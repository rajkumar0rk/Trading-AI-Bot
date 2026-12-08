# Trading AI Bot

A lightweight, event-driven Rust foundation for a 24/7 AI-assisted trading research engine. Hosted AI only; no local models or GPU. M1 is a non-trading foundation, not a strategy or a production deployment.

## Run
Install stable Rust with rustfmt and clippy.
```sh
cargo test
cargo run
curl http://127.0.0.1:8787/healthz
curl http://127.0.0.1:8787/readyz
```
Health reports process liveness; readiness intentionally returns 503 in M1 because no market data or execution is wired. Configuration is via environment (see .env.example; no automatic dotenv loading). SQLite is created in ./state by default. Use a separate state directory from existing services.

## Dependencies
Rig and Barter are optional, pinned compile candidates; no provider or exchange clients are initialized in M1.
```sh
cargo check --all-targets --all-features
```
The normal runtime does not link either until a later milestone explicitly enables it.

See [architecture](docs/architecture.md), [milestones](docs/milestones.md) and [M1 acceptance](docs/m1-acceptance.md). CI runs format, lint, tests and optional framework compilation. Do not enable order routing or paid AI calls in M1.
