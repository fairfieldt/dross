#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
program=${1:-rv-smoke}
case "$program" in
    rv-smoke) image=target/dross-rv64.Image ;;
    rv-unix)
        image=target/dross-rv64-rv-unix.Image
        cargo build --release --target riscv64gc-unknown-none-elf -p init -p dross-unixd
        program=rv-smoke
        ;;
    rv-gpu) image=target/dross-rv64-rv-gpu.Image ;;
    rv-desktop)
        image=target/dross-rv64-rv-desktop.Image
        cargo build --manifest-path desktop/Cargo.toml --release \
            --target riscv64gc-unknown-none-elf --config profile.release.debug=0 \
            -p oscar-desktop-native --features native --bin oscar-windowd --bin trash
        export DROSS_RV_WINDOWD="$PWD/desktop/target/riscv64gc-unknown-none-elf/release/oscar-windowd"
        export DROSS_RV_TRASH="$PWD/desktop/target/riscv64gc-unknown-none-elf/release/trash"
        ;;
    *) echo 'usage: build.sh [rv-smoke|rv-gpu|rv-desktop|rv-unix]' >&2; exit 2 ;;
esac
cargo build --release --target riscv64gc-unknown-none-elf -p "$program"
DROSS_RV_INIT="$PWD/target/riscv64gc-unknown-none-elf/release/$program" \
    cargo build --release --target riscv64gc-unknown-none-elf -p dross --features audit-test
python3 rv64/image.py target/riscv64gc-unknown-none-elf/release/dross "$image"
