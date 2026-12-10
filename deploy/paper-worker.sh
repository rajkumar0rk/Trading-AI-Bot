#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
 BTCUSD) lane=btc ;;
 ETHUSD) lane=eth ;;
 *) exit 2 ;;
esac
: "${COLLECTOR_ROOT:?collector path required}" "${STATE_DIR:?state path required}"
test -r "$STATE_DIR/ai-memory.sqlite3"
test -r "$HOME/.config/trading-ai-bot/paper-risk.json"
python3 bridge/paper_quotes.py --collector-root "$COLLECTOR_ROOT" --symbol "$1" |
  bin/replay_paper paper "$1" "$HOME/.config/trading-ai-bot/paper-risk.json" "$STATE_DIR/paper-$lane.sqlite3"
