# Trading AI Bot

Rust paper-only AI trading research. Hosted AI adapters, no local model hosting or real orders.

## Local dashboard

```sh
cargo run --locked
# http://127.0.0.1:8787/
```

The dashboard is loopback-only and read-only. Missing data is unavailable, not zero profit. Health is liveness only; readiness remains 503 for execution. No automatic AI dispatch. Configuration uses environment variables; do not commit secrets.

See [milestones](docs/milestones.md), [M8 replay and paper](docs/m8-acceptance.md), and [M9 operations and deployment](docs/m9-acceptance.md). The existing collector is read-only. Paper execution uses a separate database per symbol. Deployment workflow is manual and requires pinned SSH credentials and compatible host architecture; do not expose the API directly to the internet.

M10 adds an isolated, opt-in Delta India Demo adapter and production readiness checklist. See [M10 acceptance](docs/m10-acceptance.md). No unattended or live execution is enabled.

## Rust-only backend migration
The native `market_worker` replaces both Python collector adapters. `delta_demo` replaces the Python Demo CLI. Observe and paper modes are mutually exclusive per symbol; the historical collector remains independent. See [migration notes](docs/rust-only.md) for current commands and limitations.
