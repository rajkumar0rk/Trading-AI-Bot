# M1 acceptance gates

- Rust foundation, configuration and isolated SQLite migration.
- Default and explicit safe configurations accepted; invalid, live/demo, paid or order-enabled configuration rejected.
- Loopback health endpoint works; readiness stays unavailable; order route absent.
- Tests, formatting, clippy, release build and process smoke test pass on CI.
- Optional Rig + Barter candidate versions resolve and compile together in CI.
- Commit Cargo.lock once generated and verify locked build; do not claim reproducible dependencies until then.
- Runtime resource benchmark on the target VPS remains pending until deployment access and representative workload exist.
- No real AI API requests, market data subscription, credentials, exchange orders or VPS changes in M1.

M1 implementation status: awaiting CI evidence and maintainer acceptance.
