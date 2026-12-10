#!/usr/bin/env bash
set -euo pipefail
out=${1:?output directory required}
mkdir -p "$out/bin" "$out/bridge" "$out/deploy" "$out/config"
install -m 0755 target/release/trading-ai-bot "$out/bin/trading-ai-bot"
install -m 0755 target/release/examples/replay_paper "$out/bin/replay_paper"
install -m 0755 target/release/examples/memory_review "$out/bin/memory_review"
install -m 0755 target/release/examples/ai_decision "$out/bin/ai_decision"
install -m 0644 bridge/collector_bridge.py bridge/paper_quotes.py bridge/demo_adapter.py "$out/bridge/"
install -m 0644 deploy/*.service deploy/paper-worker.sh "$out/deploy/"
install -m 0755 deploy/install.sh "$out/deploy/install.sh"
install -m 0600 config/paper-risk.example.json config/ai-quota.example.json "$out/config/"
