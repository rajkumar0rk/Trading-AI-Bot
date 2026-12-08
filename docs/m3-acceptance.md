# M3 — hosted AI provider integration

M2 merged PR #2, CI run 48069881023 passed. M3 uses the pinned Rig 0.47.2 completion APIs and bundled reqwest transport. No local models, GPU, execution tools, account data or automated AI requests.

## Provider policy

- Groq: openai/gpt-oss-20b, openai/gpt-oss-120b, qwen/qwen3.8-27b.
- Gemini: gemini-3.5-flash-lite.
- OpenRouter: openrouter/free only, explicit zero-price caps on prompt/completion/request/image.
- Allowlist based on provider documentation; model availability and account limits can change. Groq/Gemini model IDs do not prove the account is free: operator must use a genuinely non-billing account/project and confirm in provider console. Do not enable on a billing-enabled account. OpenRouter is also subject to account/provider policies.
- Cloudflare is deferred (not required for these three Rig adapters).
- No paid model fallback or custom model/base URL input. No automatic cross-provider retries. Rig transport may retry transient failures internally; quota accounting and retry policy must be addressed in M4.
- Fixed harmless connectivity prompt only, 512 max output tokens, 30s caller timeout (does not guarantee cancellation of remote processing).
- Raw responses and errors are not logged; only success, requested model, latency and optional usage counters. Missing usage remains null, never assumed zero. No credentials in repository or CI.

## Manual opt-in probe

Set provider API key in local secure environment (not on command line, not in Git).
Verify billing is disabled and provider quota is available. Then:
```sh
export AI_PROBE_ENABLED=true AI_FREE_TIER_CONFIRMED=true AI_PAID_FALLBACK=false
cargo run --locked --features ai-rig --example ai_probe -- groq openai/gpt-oss-20b
# Or gemini gemini-3.5-flash-lite / openrouter openrouter/free.
```
The main server remains network-inactive with respect to AI. No probe is scheduled. No actual provider requests in CI.

## Acceptance gates

1. Locked builds and lint for default and AI-enabled targets.
2. Allowlist and fail-closed authorization tests.
3. Probe disabled by default verified without secrets.
4. Live credentialed provider connectivity, zero billing and returned usage remain unverified until operator performs opt-in probe. M4 must introduce persistent quota accounting and bounded request/retry policy before automatic calls.

References: https://console.groq.com/docs/rate-limits ; https://ai.google.dev/gemini-api/docs/pricing ; https://openrouter.ai/openrouter/free ; https://github.com/0xPlaygrounds/rig/tree/v0.47.2
