#!/bin/sh
# Builds the 32-bit x86 kernel (a Multiboot image) and a boot bundle of native programs for it:
#   target/i586/dross          the kernel, for GRUB's `multiboot` or QEMU's -kernel
#   target/i586/BUNDLE.bundle  its one module (rv64/pack.py's format), for `module` or -initrd
# usage: build.sh [selftest]
#   selftest  init and the native self-tests, on a kernel with its own audits (the default)
# KERNEL_FEATURES replaces the kernel's features (empty: none).
set -eu
cd "$(dirname "$0")/.."
bundle=${1:-selftest}
# Two targets: the kernel never touches the x87, programs do. Neither has a prebuilt standard library.
std="-Zjson-target-spec -Zbuild-std=core,alloc,compiler_builtins -Zbuild-std-features=compiler-builtins-mem"
export RUSTC_BOOTSTRAP=1
kernel_target=i586-unknown-none-softfloat
user_target=i586-unknown-none
out=target/i586
mkdir -p "$out/modules"
module() {
    python3 rv64/module.py "target/$user_target/release/$1" "$out/modules/$1" >&2
}
case "$bundle" in
    selftest)
        kernel_features=${KERNEL_FEATURES-audit-test}
        # shellcheck disable=SC2086
        cargo build --release --target "i586/$user_target.json" $std -p init -p selftest -p dross-serviced
        module init
        module selftest
        module serviced
        set -- "init=$out/modules/init" "selftest=$out/modules/selftest" "serviced=$out/modules/serviced"
        ;;
    *) echo 'usage: build.sh [selftest]' >&2; exit 2 ;;
esac
# shellcheck disable=SC2086
cargo build --release --target "i586/$kernel_target.json" $std -p dross ${kernel_features:+--features "$kernel_features"}
cp "target/$kernel_target/release/dross" "$out/dross"
python3 rv64/pack.py "$out/$bundle.bundle" "$@"
echo "$out/dross $out/$bundle.bundle"
