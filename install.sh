#!/bin/sh
# Installs calibox-panel, or updates it. All arguments go to `calibox-panel setup`:
#   curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh
#   curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh -s -- -l 0.0.0.0:19191
# With --uninstall it removes the panel and the cores, but not their configuration in /etc/calibox.
# VERSION=v0.2.0 selects a version. curl and wget use the proxy in https_proxy.
set -eu

main() {
  fail() { echo "calibox-panel: $*" >&2; exit 1; }
  [ "$(id -u)" = 0 ] || fail "run this as root"
  [ -d /run/systemd/system ] || fail "this system does not run systemd"

  if [ "${1:-}" = --uninstall ]; then
    systemctl disable --now calibox-panel.service calibox-core.service || true
    for unit in calibox-panel.service calibox-core.service; do
      file=/etc/systemd/system/$unit
      if head -n 1 "$file" 2> /dev/null | grep -q '^# Written by calibox-panel setup'; then rm "$file"; fi
    done
    systemctl daemon-reload
    rm -rf /opt/calibox
    if [ -L /usr/local/bin/calibox-panel ]; then rm /usr/local/bin/calibox-panel; fi
    echo "Removed. The configuration is still in /etc/calibox."
    return
  fi

  case $(uname -s)-$(uname -m) in
    Linux-x86_64) arch=x86_64 ;;
    Linux-aarch64) arch=arm64 ;;
    *) fail "there is no release for $(uname -s) on $(uname -m)" ;;
  esac
  name=calibox-panel-linux-$arch
  base=https://github.com/jadrens/calibox-panel/releases
  if [ -n "${VERSION:-}" ]; then base=$base/download/$VERSION; else base=$base/latest/download; fi

  dir=$(mktemp -d)
  trap 'rm -rf "$dir"' EXIT
  for file in SHA256SUMS "$name.tar.gz"; do
    if command -v curl > /dev/null; then
      curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$dir/$file" "$base/$file"
    elif command -v wget > /dev/null; then
      wget -q --max-redirect=5 -O "$dir/$file" "$base/$file"
    else
      fail "install curl or wget first"
    fi || fail "cannot download $base/$file"
  done
  # Exactly one line may name the archive.
  awk -v file="$name.tar.gz" '$2 == file' "$dir/SHA256SUMS" > "$dir/sum"
  [ "$(wc -l < "$dir/sum")" -eq 1 ] || fail "SHA256SUMS does not contain $name.tar.gz"
  (cd "$dir" && sha256sum -c sum > /dev/null) || fail "the checksum of $name.tar.gz is wrong"
  tar -C "$dir" --no-same-owner -xzf "$dir/$name.tar.gz" "$name/calibox-panel"
  "$dir/$name/calibox-panel" setup "$@"
}

# Runs only once the whole script has arrived.
main "$@"
