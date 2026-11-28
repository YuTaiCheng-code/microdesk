#!/usr/bin/env bash
# MICRODESK 一键编译：检查依赖 → 生成 FAT16 系统盘 → 编译内核/用户态 → 打 ISO
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

need=()
for c in rustc cargo gcc ld grub-mkrescue xorriso mkfs.vfat mcopy; do
  command -v "$c" >/dev/null 2>&1 || need+=("$c")
done

if [ "${#need[@]}" -gt 0 ]; then
  echo "缺少工具：${need[*]}" >&2
  echo "Debian/Ubuntu 可执行：" >&2
  echo "  sudo apt-get update && sudo apt-get install -y build-essential rustc cargo grub-pc-bin xorriso mtools dosfstools" >&2
  echo "（rustc 建议用 rustup 装，并 rustup target add x86_64-unknown-none）" >&2
  exit 1
fi

if ! rustc --print target-list 2>/dev/null | grep -qx x86_64-unknown-none; then
  echo "缺少 target x86_64-unknown-none，执行：rustup target add x86_64-unknown-none" >&2
  exit 1
fi

echo "[1/3] 生成 16MB FAT16 系统盘 build/disk.img"
make disk

echo "[2/3] 编译 kernel / init / bsh"
make kernel bsh >/dev/null

echo "[3/3] 打包 GRUB ISO"
make iso

echo
echo "完成："
ls -lh build/microkernel.iso build/disk.img
echo
echo "启动： bash scripts/build.sh --run"
if [ "${1:-}" = "--run" ]; then
  exec make run
fi
