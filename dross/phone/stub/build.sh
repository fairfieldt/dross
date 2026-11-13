#!/bin/sh
# Build the first image for a phone. It issues PSCI through smc, as the phone needs; test_stub.py derives its own hvc copy.
set -eu
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
target=$root/target/phone-stub
case "${1:-fajita}" in
    fajita) features=; image=$root/target/phone-stub.Image ;;
    enchilada) features=enchilada; image=$root/target/phone-stub-enchilada.Image ;;
    *) echo 'usage: build.sh [fajita|enchilada]' >&2; exit 2 ;;
esac
cargo build --release --target aarch64-unknown-none-softfloat --target-dir "$target" --features "$features"
python3 image.py "$target/aarch64-unknown-none-softfloat/release/phone-stub" "$image"
