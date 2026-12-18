#!/usr/bin/env bash
# Install minisign from its official static release (jammy has no package) for
# the runner's architecture.
set -euo pipefail

MINISIGN_VERSION="${MINISIGN_VERSION:-0.11}"
case "$(uname -m)" in
  x86_64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) echo "unsupported arch $(uname -m)" >&2; exit 1 ;;
esac

tmp="$(mktemp -d)"
curl -fsSL --retry 3 -o "$tmp/minisign.tar.gz" \
  "https://github.com/jedisct1/minisign/releases/download/${MINISIGN_VERSION}/minisign-${MINISIGN_VERSION}-linux.tar.gz"
# Pin the archive before extracting or executing the verifier.
echo "f0a0954413df8531befed169e447a66da6868d79052ed7e892e50a4291af7ae0  $tmp/minisign.tar.gz" | sha256sum --check -
tar -xzf "$tmp/minisign.tar.gz" -C "$tmp"
bin="$(find "$tmp" -type f -name minisign -path "*${arch}*" | head -n 1)"
[ -n "$bin" ] || { echo "no $arch minisign in the archive" >&2; exit 1; }
sudo install "$bin" /usr/local/bin/minisign
minisign -v
