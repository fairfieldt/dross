#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
program=${1:-rv-smoke}
case "$program" in
    rv-smoke) image=target/dross-aarch64.Image ;;
    *) echo 'usage: build.sh [rv-smoke]' >&2; exit 2 ;;
esac
cargo build --release --target aarch64-unknown-none -p "$program" --bin "$program"
python3 rv64/module.py "target/aarch64-unknown-none/release/$program" "target/aarch64-modules/$program.elf"
DROSS_A64_INIT="$PWD/target/aarch64-modules/$program.elf" \
    cargo build --release --target aarch64-unknown-none-softfloat -p dross --features audit-test
python3 aarch64/image.py target/aarch64-unknown-none-softfloat/release/dross "$image"
