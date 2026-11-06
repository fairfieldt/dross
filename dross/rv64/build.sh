#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
program=${1:-rv-smoke}
# The hosted Radeon C core needs LLVM's RV64 backend on macOS.
# Conventional target CC/AR overrides remain authoritative.
if [ "$(uname -s)" = Darwin ] && [ -z "${CC_riscv64gc_unknown_none_elf:-}" ] && command -v brew >/dev/null 2>&1; then
    rv_llvm_prefix=$(brew --prefix llvm 2>/dev/null || true)
    if [ -x "$rv_llvm_prefix/bin/clang" ]; then
        export CC_riscv64gc_unknown_none_elf="$rv_llvm_prefix/bin/clang"
        export AR_riscv64gc_unknown_none_elf="${AR_riscv64gc_unknown_none_elf:-$rv_llvm_prefix/bin/llvm-ar}"
    fi
fi
case "$program" in
    rv-smoke) image=target/dross-rv64.Image ;;
    rv-gpu) image=target/dross-rv64-rv-gpu.Image ;;
    rv-usb) image=target/dross-rv64-rv-usb.Image ;;
    rv-usb-storage) image=target/dross-rv64-rv-usb-storage.Image ;;
    rv-net) image=target/dross-rv64-rv-net.Image ;;
    rv-storage) image=target/dross-rv64-rv-storage.Image ;;
    rv-board) image=target/dross-rv64-rv-board.Image ;;
    rv-desktop)
        image=target/dross-rv64-rv-desktop.Image
        cargo build --manifest-path desktop/Cargo.toml --release \
            --target riscv64gc-unknown-none-elf --config profile.release.debug=0 \
            -p oscar-desktop-native --features native --bin oscar-windowd --bin trash
        export DROSS_RV_WINDOWD="$PWD/desktop/target/riscv64gc-unknown-none-elf/release/oscar-windowd"
        export DROSS_RV_TRASH="$PWD/desktop/target/riscv64gc-unknown-none-elf/release/trash"
        ;;
    *) echo 'usage: build.sh [rv-smoke|rv-gpu|rv-desktop|rv-usb|rv-usb-storage|rv-net|rv-storage|rv-board]' >&2; exit 2 ;;
esac
package=$program
case "$program" in rv-usb|rv-usb-storage) package=rv-gpu ;; esac
features=""
[ "$program" != rv-net ] || features="--features native"
cargo build --release --target riscv64gc-unknown-none-elf -p "$package" --bin "$program" $features
DROSS_RV_INIT="$PWD/target/riscv64gc-unknown-none-elf/release/$program" \
    cargo build --release --target riscv64gc-unknown-none-elf -p dross --features audit-test
python3 rv64/image.py target/riscv64gc-unknown-none-elf/release/dross "$image"
