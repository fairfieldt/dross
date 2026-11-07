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
    rv-unix)
        image=target/dross-rv64-rv-unix.Image
        cargo build --release --target riscv64gc-unknown-none-elf -p init -p dross-unixd
        program=rv-smoke
        ;;
    rv-plain)
        # A kernel for module bundles, with no self-tests.
        image=target/dross-rv64-plain.Image
        program=rv-smoke
        kernel_features=
        ;;
    rv-gpu) image=target/dross-rv64-rv-gpu.Image ;;
    rv-usb) image=target/dross-rv64-rv-usb.Image ;;
    rv-usb-storage) image=target/dross-rv64-rv-usb-storage.Image ;;
    rv-usb-hotplug) image=target/dross-rv64-rv-usb-hotplug.Image ;;
    rv-net) image=target/dross-rv64-rv-net.Image ;;
    rv-storage) image=target/dross-rv64-rv-storage.Image ;;
    rv-sd-dump) image=target/dross-rv64-rv-sd-dump.Image ;;
    rv-sd-bench) image=target/dross-rv64-rv-sd-bench.Image ;;
    rv-board) image=target/dross-rv64-rv-board.Image ;;
    rv-audio) image=target/dross-rv64-rv-audio.Image ;;
    rv-audio-tone) image=target/dross-rv64-rv-audio-tone.Image ;;
    rv-audio-service-check) image=target/dross-rv64-rv-audio-service-check.Image ;;
    rv-usb-fs)
        image=target/dross-rv64-rv-usb-fs.Image
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 \
            -p fsd -p rv-storage --bin fsd --bin rv-file-probe
        export DROSS_RV_FSD="$PWD/target/riscv64gc-unknown-none-elf/release/fsd"
        export DROSS_RV_FILE_PROBE="$PWD/target/riscv64gc-unknown-none-elf/release/rv-file-probe"
        : "${DROSS_RV_FIXTURE:?set DROSS_RV_FIXTURE to a disposable 16 MiB ext4 image}"
        ;;
    rv-nvme)
        # DROSS_RV_NVME_MODE picks the check; the default only reads. Only read-only may run on the board.
        image=target/dross-rv64-rv-nvme${DROSS_RV_NVME_MODE:+-$DROSS_RV_NVME_MODE}.Image
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 -p fsd --bin fsd
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 -p nvmed --features native --bin nvmed --bin nvme-check
        for module in nvmed:DROSS_RV_NVMED nvme-check:DROSS_RV_NVME_CHECK fsd:DROSS_RV_FSD; do
            compact_module="$PWD/target/rv64-modules/${module%%:*}.elf"
            python3 rv64/module.py "target/riscv64gc-unknown-none-elf/release/${module%%:*}" "$compact_module"
            export "${module##*:}=$compact_module"
        done
        ;;
    rv-sd-fs)
        image=target/dross-rv64-rv-sd-fs.Image
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 -p fsd --bin fsd
        : "${DROSS_RV_FIXTURE:?set DROSS_RV_FIXTURE to a disposable ext4 image}"
        : "${DROSS_RV_SD_RANGE:?set DROSS_RV_SD_RANGE to START:COUNT above the firmware}"
        python3 rv64/module.py target/riscv64gc-unknown-none-elf/release/fsd target/rv64-modules/fsd.elf
        export DROSS_RV_FSD="$PWD/target/rv64-modules/fsd.elf"
        unset DROSS_RV_SD_CLIENT
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 -p rv-sd-fs --bin rv-sd-file-client
        python3 rv64/module.py target/riscv64gc-unknown-none-elf/release/rv-sd-file-client target/rv64-modules/rv-sd-file-client.elf
        export DROSS_RV_SD_CLIENT="$PWD/target/rv64-modules/rv-sd-file-client.elf"
        ;;
    rv-net-stack)
        image=target/dross-rv64-rv-net-stack.Image
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 -p rv-net --features native --bin rv-net
        cargo build --release --target riscv64gc-unknown-none-elf --config profile.release.debug=0 -p rv-net-stack --bin rv-net-client
        export DROSS_RV_ETHERNET_DRIVER="$PWD/target/riscv64gc-unknown-none-elf/release/rv-net"
        export DROSS_RV_NET_CLIENT="$PWD/target/riscv64gc-unknown-none-elf/release/rv-net-client"
        : "${DROSS_RV_NETD:?set DROSS_RV_NETD to the native RV64 Netstack3 ELF (netstack3/build-netd.py --arch riscv64)}"
        for module in DROSS_RV_ETHERNET_DRIVER DROSS_RV_NET_CLIENT DROSS_RV_NETD; do
            case "$module" in
                DROSS_RV_ETHERNET_DRIVER) source_module=$DROSS_RV_ETHERNET_DRIVER ;;
                DROSS_RV_NET_CLIENT) source_module=$DROSS_RV_NET_CLIENT ;;
                DROSS_RV_NETD) source_module=$DROSS_RV_NETD ;;
            esac
            compact_module="$PWD/target/rv64-modules/$module.elf"
            python3 rv64/module.py "$source_module" "$compact_module"
            export "$module=$compact_module"
        done
        ;;

    rv-desktop)
        image=target/dross-rv64-rv-desktop.Image
        # Printed at boot, so a log says what ran. An export of the tree names its own.
        export DROSS_BUILD_SHA="${DROSS_BUILD_SHA:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}"
        cargo build --manifest-path desktop/Cargo.toml --release \
            --target riscv64gc-unknown-none-elf --config profile.release.debug=0 \
            -p oscar-desktop-native --features native --bin oscar-windowd
        cargo build --manifest-path desktop/Cargo.toml --release \
            --target riscv64gc-unknown-none-elf --config profile.release.debug=0 \
            -p oscar-trash --features app --bin trash --bin oscar-terminal
        export DROSS_RV_WINDOWD="$PWD/desktop/target/riscv64gc-unknown-none-elf/release/oscar-windowd"
        export DROSS_RV_TRASH="$PWD/desktop/target/riscv64gc-unknown-none-elf/release/trash"
        export DROSS_RV_FONT_SANS="$PWD/desktop/fonts/NotoSans-Regular.ttf"
        export DROSS_RV_FONT_MONO="$PWD/desktop/fonts/NotoSansMono-Regular.ttf"
        ;;
    *) echo 'usage: build.sh [rv-smoke|rv-unix|rv-gpu|rv-desktop|rv-usb|rv-usb-storage|rv-usb-hotplug|rv-net|rv-storage|rv-sd-dump|rv-sd-bench|rv-sd-fs|rv-board|rv-audio|rv-audio-tone|rv-audio-service-check|rv-usb-fs|rv-net-stack|rv-nvme|rv-plain]' >&2; exit 2 ;;
esac
package=$program
case "$program" in rv-usb|rv-usb-storage|rv-usb-hotplug) package=rv-gpu ;; rv-audio-tone|rv-audio-service-check) package=rv-audio ;; rv-sd-dump|rv-sd-bench) package=rv-storage ;; esac
features=""
case "$program" in rv-net) features="--features native" ;; rv-net-stack) features="--features supervisor" ;; esac
cargo build --release --target riscv64gc-unknown-none-elf -p "$package" --bin "$program" $features
python3 rv64/module.py "target/riscv64gc-unknown-none-elf/release/$program" "target/rv64-modules/$program.elf"
kernel_features=${kernel_features---features audit-test}
DROSS_RV_INIT="$PWD/target/rv64-modules/$program.elf" \
    cargo build --release --target riscv64gc-unknown-none-elf -p dross $kernel_features
python3 rv64/image.py target/riscv64gc-unknown-none-elf/release/dross "$image"
