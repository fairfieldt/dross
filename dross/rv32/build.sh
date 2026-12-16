#!/bin/sh
# Builds the 32-bit RISC-V (RV32GC + Sv32) kernel and a boot bundle of native programs:
#   target/rv32/NAME.kernel    the ELF kernel, for QEMU's -kernel
#   target/rv32/NAME.bundle    its module bundle (rv64/pack.py's format), for -initrd
#   target/rv32/dross          the kernel of whichever bundle was built last
# usage: build.sh [selftest]
#        build.sh bundle NAME INIT_CONF [PACKAGE[=BINARY] | MODULE=FILE]...
set -eu
cd "$(dirname "$0")/.."
mode=${1:-selftest}
std="-Zjson-target-spec -Zbuild-std=core,alloc,compiler_builtins -Zbuild-std-features=compiler-builtins-mem"
export RUSTC_BOOTSTRAP=1
target=riscv32gc-unknown-none-elf
target_spec="rv32/$target.json"
out=target/rv32
mkdir -p "$out/modules"
module() {
    python3 rv64/module.py "target/$target/release/$1" "$out/modules/$1" >&2
}
case "$mode" in
    selftest)
        bundle=selftest
        kernel_features=${KERNEL_FEATURES-audit-test}
        # shellcheck disable=SC2086
        cargo build --release --target "$target_spec" $std -p init -p selftest -p dross-serviced
        module init
        module selftest
        module serviced
        set -- "init=$out/modules/init" "selftest=$out/modules/selftest" "serviced=$out/modules/serviced"
        ;;
    bundle)
        [ $# -ge 3 ] || { echo 'usage: build.sh bundle NAME INIT_CONF [PACKAGE[=BINARY] | MODULE=FILE]...' >&2; exit 2; }
        bundle=$2
        conf=$3
        shift 3
        kernel_features=${KERNEL_FEATURES-}
        packages='-p init -p dross-serviced'
        binaries=
        files=
        for item in "$@"; do
            case "$item" in
                *=*/*) files="$files $item" ;;
                *=*) packages="$packages -p ${item%%=*}"; binaries="$binaries ${item#*=}" ;;
                *) packages="$packages -p $item"; binaries="$binaries $item" ;;
            esac
        done
        # shellcheck disable=SC2086
        cargo build --release --target "$target_spec" $std $packages ${FEATURES:+--features "$FEATURES"}
        module init
        module serviced
        set -- "init=$out/modules/init" "serviced=$out/modules/serviced" "init.conf=$conf"
        for binary in $binaries; do
            module "$binary"
            set -- "$@" "$binary=$out/modules/$binary"
        done
        for file in $files; do
            set -- "$@" "$file"
        done
        ;;
    *) echo 'usage: build.sh [selftest] | build.sh bundle NAME INIT_CONF [PACKAGE[=BINARY] | MODULE=FILE]...' >&2; exit 2 ;;
esac
# shellcheck disable=SC2086
cargo build --release --target "$target_spec" $std -p dross ${kernel_features:+--features "$kernel_features"}
cp "target/$target/release/dross" "$out/$bundle.kernel"
cp "$out/$bundle.kernel" "$out/dross"
python3 rv64/pack.py "$out/$bundle.bundle" "$@"
echo "$out/$bundle.kernel $out/$bundle.bundle"
