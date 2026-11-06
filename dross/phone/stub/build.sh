#!/bin/sh
# Build the first image for a phone. It issues PSCI through smc, as the phone needs; test_stub.py derives its own hvc copy.
set -eu
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
target=$root/target/phone-stub
cargo build --release --target aarch64-unknown-none-softfloat --target-dir "$target"
python3 image.py "$target/aarch64-unknown-none-softfloat/release/phone-stub" "$root/target/phone-stub.Image"
