# M1 architecture decision

- Native Rust, Tokio current-thread runtime, Axum loopback health API, SQLite application state; React + TypeScript UI later (M9).
- Reuse [Rig](https://github.com/0xPlaygrounds/rig) for hosted AI transport and tools (M3/M5). Candidate rig-core 0.47.2; no local model, GPU or paid fallback.
- Selectively reuse [Barter](https://github.com/barter-rs/barter-rs) for trading primitives (M7). Candidate barter 0.14.0. No complete application fork. Review licenses and transitive dependencies before shipping. Keep both optional to avoid loading unnecessary runtime components. Compatibility build is not a runtime benchmark.
- Existing collector is the only market-data source; use read-only integration in M2, no duplicate collection or migration of existing state.
- Reuse existing Delta execution adapter only after verifying demo endpoints and contract semantics in M7/M10. No trading credentials in M1; no live execution implementation.
- Custom event triggers, quota accounting, risk, AI memory and verification. AI proposes decisions; deterministic risk controls and protective stops are independent.
- Separate state directory, services, and credentials; no changes to existing VPS services.
- VPS target to validate later: <= 1 CPU and <= 1 GiB RAM for this process where practical, measured with actual workload before deployment. No guarantee yet.
- Free-tier quotas must be verified per provider/account; no quota circumvention or paid failover.
