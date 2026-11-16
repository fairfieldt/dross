#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
program=${1:-rv-smoke}
# A kernel to boot from a module bundle, with the native programs its init.conf starts.
if [ "$program" = virtio ]; then
    cargo build --release --target aarch64-unknown-none --config profile.release.debug=0 \
        -p init -p dross-unixd -p fsd --bin init --bin unixd --bin fsd --bin block-relay \
        -p service-check --bin eth-relay --bin seat-relay --bin files-check
    cargo build --release --target aarch64-unknown-none --config profile.release.debug=0 \
        -p virtiod --features native --bin virtiod
    cargo build --release --target aarch64-unknown-none --config profile.release.debug=0 \
        -p ramdiskd --features native --bin ramdiskd
    cargo build --manifest-path desktop/Cargo.toml --release --target aarch64-unknown-none --config profile.release.debug=0 \
        -p oscar-desktop-native --features native --bins
    cargo build --manifest-path desktop/Cargo.toml --release --target aarch64-unknown-none --config profile.release.debug=0 \
        -p oscar-trash --features app --bins
    program=rv-smoke
fi
case "$program" in
    rv-smoke) image=target/dross-aarch64.Image ;;
    *) echo 'usage: build.sh [rv-smoke|virtio]' >&2; exit 2 ;;
esac
cargo build --release --target aarch64-unknown-none -p "$program" --bin "$program"
python3 rv64/module.py "target/aarch64-unknown-none/release/$program" "target/aarch64-modules/$program.elf"
DROSS_A64_INIT="$PWD/target/aarch64-modules/$program.elf" \
    cargo build --release --target aarch64-unknown-none-softfloat -p dross --features audit-test
python3 aarch64/image.py target/aarch64-unknown-none-softfloat/release/dross "$image"
