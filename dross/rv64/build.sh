#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --target riscv64gc-unknown-none-elf -p rv-smoke
DROSS_RV_INIT="$PWD/target/riscv64gc-unknown-none-elf/release/rv-smoke" \
    cargo build --release --target riscv64gc-unknown-none-elf -p dross --features audit-test
python3 rv64/image.py target/riscv64gc-unknown-none-elf/release/dross target/dross-rv64.Image
