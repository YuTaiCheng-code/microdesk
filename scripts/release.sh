#!/usr/bin/env bash
# 打一个发行版：用法 scripts/release.sh 0.2.0
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"; cd "$ROOT"
V="${1:?用法: scripts/release.sh <版本号，如 0.2.0>}"
[ -f build/microkernel.iso ] || bash scripts/build.sh

mkdir -p dist
ISO="dist/microdesk-$V-x86_64.iso"
cp build/microkernel.iso "$ISO"
(cd dist && sha256sum "$(basename "$ISO")" > "$(basename "$ISO").sha256")

gh release create "v$V" "$ISO" "$ISO.sha256" \
  -t "MICRODESK $V" \
  --notes "MICRODESK $V 发布。运行：qemu-system-x86_64 -cdrom $(basename "$ISO") -m 256"
