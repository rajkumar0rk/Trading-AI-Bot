# M9 — dashboard, reliability and deployment preparation

M8 passed CI 48447569704, PR #8 merged. Actual historical AI profitability not yet established.

## Dashboard
Embedded, dependency-free HTML/CSS/JS served by Rust Axum, deliberately replacing planned React frontend to keep the initial single-binary deployment small. No Node runtime on VPS. Read-only loopback UI at http://127.0.0.1:8787/; use SSH local forwarding from a trusted workstation. No direct public IP exposure or trading controls. Market status uses M2 validation; missing databases and stale paper quotes explicitly marked. Paper metrics use fixed BTC/ETH paper DB names; local 24h quota aggregates not provider entitlement. No credential, raw prompt or model reasoning output. Refresh every 5s when visible; clears cards on API failure. /readyz stays 503.

## Deployment
Manual GitHub Actions workflow Deploy isolated paper dashboard, main branch only, environment paper-vps. Configure VPS_HOST, VPS_USER, VPS_SSH_KEY, VPS_KNOWN_HOSTS as environment secrets. Use a non-root user, verified host key and compatible x86_64 Linux/glibc (build on Ubuntu 22.04), python3, curl, flock and working user systemd. Enable user lingering through host administrator if needed for 24/7 service; no sudo in scripts. No existing bots, ports, collector settings or secrets copied. Port 8787 must be free or owned by this app. Do not deploy until the host and resources are verified.

Package contains release binaries and scripts. Install isolates state under ~/.local/share/trading-ai-bot and configuration under ~/.config/trading-ai-bot. Dedicated systemd user units; immutable release SHA, health-checked switch, rollback of dashboard on failure. No automatic service activation beyond read-only dashboard and dry-run trigger monitor. Installer refuses upgrade while its own adapter or paper worker is active. No automatic pruning of releases; operator must inspect disk use. CPU/memory caps are proposed, not measured, and aggregate of optional services may exceed a small VPS budget.

## Optional operation (after actual deployment)
Set collector.env COLLECTOR_ROOT to the verified existing collector path (read permission only). Start one BTC adapter:
```sh
systemctl --user enable --now trading-ai-market@BTCUSD.service
journalctl --user -u trading-ai-market@BTCUSD.service -n 30 --no-pager
```
Initialize memory via existing memory_review CLI in STATE_DIR; verify account limits and free-tier credentials before manual AI analysis. Paper policy must be checked against contract metadata. Explicit opt-in:
```sh
systemctl --user enable --now trading-ai-paper@BTCUSD.service
journalctl --user -u trading-ai-paper@BTCUSD.service -n 30 --no-pager
```
Only start after fresh quote stream and adequate host resources are verified. No automatic AI dispatch; proposals still manual. Do not run ETH paper independently if intending one combined capital account. Systemd restarts failed workers, but cannot guarantee quotes, fills or stop protection during a gap. Check dashboard and logs; actual resource benchmark, sustained feed, failure recovery, API connectivity and VPS soak still required.

## Acceptance
CI validates Rust tests, dashboard API, read-only routes, JS syntax, shell syntax, release and smoke. Actual SSH deployment requires target secrets and a manually dispatched workflow; verify systemd unit status, health, resource limits and live quote/market freshness before claiming operational completion. No real/demo order activation.
