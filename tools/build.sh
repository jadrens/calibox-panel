#!/usr/bin/env bash
# Builds the static program with its pages and packs it:
#   tools/build.sh   ->   dist/calibox-panel-linux-<x86_64|arm64>.tar.gz
# It builds for the processor that it runs on. Needs Rust with the musl target, Bun and musl-gcc.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

cpu=$(uname -m)
case $cpu in
  x86_64) arch=x86_64 ;;
  aarch64) arch=arm64 ;;
  *) echo "unknown processor $cpu" >&2; exit 1 ;;
esac
triple=$cpu-unknown-linux-musl
name=calibox-panel-linux-$arch

(cd web && bun install --frozen-lockfile && bun run build)
export "CC_${triple//-/_}=musl-gcc"
CALIBOX_PANEL_UI=$PWD/web/public cargo build --release --locked --target "$triple"
program=${CARGO_TARGET_DIR:-target}/$triple/release/calibox-panel
if [[ $(readelf -lW "$program") == *INTERP* ]]; then echo "$program is not static" >&2; exit 1; fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p dist "$stage/$name"
install -m 755 "$program" "$stage/$name/"
install -m 644 LICENSE "$stage/$name/"
tar -C "$stage" --owner=0 --group=0 --numeric-owner -czf "dist/$name.tar.gz" "$name"
ls -l dist
