#!/usr/bin/env bash
# Install an already verified, isolated release as the current user. Never use sudo.
set -euo pipefail
umask 077
release=${1:?release SHA required}
bundle=${2:?bundle directory required}
[[ "$release" =~ ^[0-9a-f]{40}$ ]]
[[ "$(id -u)" != 0 ]]
root="$HOME/.local/share/trading-ai-bot"
units="$HOME/.config/systemd/user"
config="$HOME/.config/trading-ai-bot"
mkdir -p "$root/releases" "$root/state" "$units" "$config"
exec 9>"$root/deploy.lock"
flock -n 9
systemctl --user show-environment >/dev/null
# Do not upgrade while a paper worker or adapter is active; operator must stop it explicitly.
for symbol in BTCUSD ETHUSD; do
  for service in trading-ai-ai trading-ai-market trading-ai-paper; do
    if systemctl --user is-active --quiet "$service@$symbol.service"; then
      echo "Stop $service@$symbol.service before upgrading" >&2; exit 1
    fi
  done
done
if systemctl --user is-active --quiet trading-ai-demo-monitor.service; then
  echo "Stop trading-ai-demo-monitor.service before upgrading" >&2; exit 1
fi
target="$root/releases/$release"
test ! -e "$target"
stage=$(mktemp -d "$root/releases/.stage.XXXXXXXX")
previous=""
if [[ -L "$root/current" ]]; then previous=$(readlink "$root/current"); fi
backup=$(mktemp -d "$root/.units.XXXXXXXX")
names=(trading-ai-bot.service trading-ai-market@.service trading-ai-paper@.service trading-ai-ai@.service trading-ai-demo-monitor.service)
for unit in "${names[@]}"; do
  if [[ -f "$units/$unit" ]]; then cp "$units/$unit" "$backup/$unit"; fi
done
was_active=false
was_enabled=false
if systemctl --user is-active --quiet trading-ai-bot.service; then was_active=true; fi
if systemctl --user is-enabled --quiet trading-ai-bot.service; then was_enabled=true; fi
changed=false
rollback() {
  local rc=$?
  if [[ "$rc" != 0 && "$changed" == true ]]; then
    systemctl --user stop trading-ai-bot.service || true
    if [[ -n "$previous" ]]; then ln -sfn "$previous" "$root/.rollback"; mv -Tf "$root/.rollback" "$root/current"; else rm -f "$root/current"; fi
    for unit in "${names[@]}"; do
      if [[ -f "$backup/$unit" ]]; then cp "$backup/$unit" "$units/$unit"; else rm -f "$units/$unit"; fi
    done
    systemctl --user daemon-reload || true
    if [[ "$was_enabled" == false ]]; then systemctl --user disable trading-ai-bot.service || true; fi
    if [[ "$was_active" == true ]]; then systemctl --user start trading-ai-bot.service || true; fi
  fi
  rm -rf "$stage" "$backup"
  return "$rc"
}
trap rollback EXIT
cp -a "$bundle/." "$stage/"
test -x "$stage/bin/trading-ai-bot"
test -x "$stage/bin/replay_paper"
test -x "$stage/bin/market_worker"
test -x "$stage/bin/delta_demo"
test -x "$stage/bin/ai_worker"
# Never overwrite an existing risk policy.
if [[ ! -f "$config/paper-risk.json" ]]; then cp "$stage/config/paper-risk.example.json" "$config/paper-risk.json"; fi
mv "$stage" "$target"
changed=true
ln -s "$target" "$root/.next-$release"
mv -Tf "$root/.next-$release" "$root/current"
for unit in "${names[@]}"; do install -m 0644 "$target/deploy/$unit" "$units/$unit"; done
systemctl --user daemon-reload
systemctl --user restart trading-ai-bot.service
for attempt in $(seq 1 15); do
  if systemctl --user is-active --quiet trading-ai-bot.service &&
     curl -fsS --max-time 2 http://127.0.0.1:8787/healthz | grep -q '"orders_enabled":false' &&
     curl -fsS --max-time 2 http://127.0.0.1:8787/api/status | grep -q '"automatic_ai":false'; then
    systemctl --user enable trading-ai-bot.service
    echo "Verified paper-only dashboard release $release"
    exit 0
  fi
  sleep 1
done
echo "Health check failed; restoring prior release" >&2
exit 1
