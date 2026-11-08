#!/bin/sh
# oscar-quakegl is dynamic musl, as Mesa's libraries need. MESA is build-mesa-rv64.sh's install root, with its
# headers in MESA/usr/include; MUSL names the architecture's shared musl loader.
set -eu
cd "$(dirname "$0")/.."
: "${MESA:?set MESA to the Mesa install root}"
: "${MUSL:?set MUSL to ld-musl-riscv64.so.1}"
export MESA MUSL
arch=${DROSS_LINUX_ARCH:-riscv64}
case "$arch" in
    riscv64) rust_target=riscv64gc-unknown-linux-musl; directory=quakegl-musl; cpu_flag=-mcpu=baseline_rv64 ;;
    aarch64) rust_target=aarch64-unknown-linux-musl; directory=quakegl-musl-aarch64; cpu_flag= ;;
    *) echo "unsupported Quake architecture: $arch" >&2; exit 2 ;;
esac
export OSCAR_QUAKE_ARCH=$arch
export OSCAR_GL_INCLUDE="$MESA/usr/include"
export OSCAR_MUSL_UNWIND="$(rustc --print sysroot)/lib/rustlib/$rust_target/lib/self-contained/libunwind.a"
tools="$PWD/target/$directory/tools"
mkdir -p "$tools" "target/$directory/bin"

# Rust links through this one: the shared musl, for dlopen, as in gpu/build-musl.sh.
# The AArch64 build is for the Apple-silicon HVF desktop. Zig 0.14 does not
# accept Rust's default Cortex-A53 erratum flag; this host is not a Cortex-A53.
cat > "$tools/link-cc" <<'LINK'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in -lc|-ldl|-lgcc_s|-Wl,--fix-cortex-a53-843419) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target "$OSCAR_QUAKE_ARCH-linux-musl" -dynamic "$@" "$OSCAR_MUSL_UNWIND" -L"$MESA/usr/lib" -lEGL "$MUSL" "-Wl,--dynamic-linker=/lib/ld-musl-$OSCAR_QUAKE_ARCH.so.1"
LINK
cat > "$tools/cc" <<CC
#!/bin/sh
for arg in "\$@"; do
    shift
    case "\$arg" in --target=*) ;; *) set -- "\$@" "\$arg" ;; esac
done
exec zig cc -target $arch-linux-musl $cpu_flag "\$@"
CC
cat > "$tools/ar" <<'AR'
#!/bin/sh
exec zig ar "$@"
AR
chmod +x "$tools/link-cc" "$tools/cc" "$tools/ar"
name=$(printf %s "$rust_target" | tr - _)
key=$(printf %s "$name" | tr a-z A-Z)
export "CC_$name=$tools/cc"
export "AR_$name=$tools/ar"
export "CARGO_TARGET_${key}_LINKER=$tools/link-cc"
export "CARGO_TARGET_${key}_RUSTFLAGS=-C target-feature=-crt-static -C link-self-contained=no"
cargo build --release --target "$rust_target" --target-dir "target/$directory" -p oscar-quakegl --bin oscar-quakegl
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
"$objcopy" --strip-all "target/$directory/$rust_target/release/oscar-quakegl" "target/$directory/bin/oscar-quakegl"
