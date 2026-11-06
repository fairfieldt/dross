#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
program=${1:-rv-smoke}
case "$program" in
    rv-smoke) image=target/dross-rv64.Image ;;
    rv-gpu) image=target/dross-rv64-rv-gpu.Image ;;
    *) echo 'usage: build.sh [rv-smoke|rv-gpu]' >&2; exit 2 ;;
esac
cargo build --release --target riscv64gc-unknown-none-elf -p "$program"
DROSS_RV_INIT="$PWD/target/riscv64gc-unknown-none-elf/release/$program" \
    cargo build --release --target riscv64gc-unknown-none-elf -p dross --features audit-test
python3 rv64/image.py target/riscv64gc-unknown-none-elf/release/dross "$image"
