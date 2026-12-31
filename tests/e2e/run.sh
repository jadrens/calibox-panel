#!/usr/bin/env bash
# Runs dist/calibox-panel-linux-*.tar.gz in a container with systemd: tests/e2e/run.sh
# Needs podman or docker, and the network, because it installs real releases of calibox-core.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
engine=${ENGINE:-$(command -v podman || command -v docker)}
"$engine" build -q -t calibox-panel-e2e tests/e2e
container=$("$engine" run -d --rm --privileged --cgroupns=private --tmpfs /run --tmpfs /tmp \
  -v "$PWD/dist:/dist:ro" -v "$PWD/tests/e2e:/e2e:ro" -v "$PWD/install.sh:/install.sh:ro" \
  calibox-panel-e2e)
trap '"$engine" stop -t 5 "$container" > /dev/null' EXIT
for _ in {1..60}; do
  state=$("$engine" exec "$container" systemctl is-system-running 2> /dev/null || true)
  case $state in running | degraded) break ;; esac
  sleep 0.5
done
"$engine" exec "$container" python3 -I /e2e/test.py || {
  "$engine" exec "$container" journalctl --no-pager -n 80 -u calibox-panel -u calibox-core -u calibox-panel-update
  exit 1
}
