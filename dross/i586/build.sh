#!/bin/sh
# Builds the 32-bit x86 kernel (a Multiboot image) and a boot bundle of native programs for it:
#   target/i586/NAME.kernel    the kernel, for GRUB's `multiboot` or QEMU's -kernel
#   target/i586/NAME.bundle    its one module (rv64/pack.py's format), for `module` or -initrd
#   target/i586/dross          the kernel of whichever bundle was built last
# A bundle goes with its own kernel: the self-tests' has audits a plain bundle's kernel is built without.
# usage: build.sh [selftest]
#        build.sh bundle NAME INIT_CONF [PACKAGE[=BINARY] | MODULE=FILE]...
#   selftest  init and the native self-tests, on a kernel with its own audits (the default)
#   bundle    init, serviced and each PACKAGE's program (BINARY when it isn't named as the package is), with
#             INIT_CONF as init's script and each FILE as it is under the name MODULE (a FILE has a `/` in it)
# KERNEL_FEATURES replaces the kernel's features (empty: none); a bundle's kernel has none unless it says.
# FEATURES gives a bundle's programs cargo features, as PACKAGE/FEATURE (audiod/native: audiod's binary needs it).
set -eu
cd "$(dirname "$0")/.."
mode=${1:-selftest}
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
case "$mode" in
    selftest)
        bundle=selftest
        kernel_features=${KERNEL_FEATURES-audit-test}
        # shellcheck disable=SC2086
        cargo build --release --target "i586/$user_target.json" $std -p init -p selftest -p dross-serviced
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
        cargo build --release --target "i586/$user_target.json" $std $packages ${FEATURES:+--features "$FEATURES"}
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
cargo build --release --target "i586/$kernel_target.json" $std -p dross ${kernel_features:+--features "$kernel_features"}
cp "target/$kernel_target/release/dross" "$out/$bundle.kernel"
cp "$out/$bundle.kernel" "$out/dross"
python3 rv64/pack.py "$out/$bundle.bundle" "$@"
echo "$out/$bundle.kernel $out/$bundle.bundle"
