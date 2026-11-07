#!/bin/sh
# oscar-quakegl for RISC-V: a dynamic musl program, as Mesa's libraries need. MESA is build-mesa-rv64.sh's install root, with its
# headers in MESA/usr/include, and MUSL its lib/ld-musl-riscv64.so.1. Writes ../target/quakegl-musl/bin/oscar-quakegl.
set -eu
cd "$(dirname "$0")/.."
: "${MESA:?set MESA to the Mesa install root}"
: "${MUSL:?set MUSL to ld-musl-riscv64.so.1}"
export MESA MUSL
export OSCAR_GL_INCLUDE="$MESA/usr/include"
export OSCAR_MUSL_UNWIND="$(rustc --print sysroot)/lib/rustlib/riscv64gc-unknown-linux-musl/lib/self-contained/libunwind.a"
tools="$PWD/target/quakegl-musl/tools"
mkdir -p "$tools" target/quakegl-musl/bin

# Rust links through this one: the shared musl, for dlopen, as in gpu/build-musl.sh.
cat > "$tools/link-cc" <<'LINK'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in -lc|-ldl|-lgcc_s) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target riscv64-linux-musl -dynamic "$@" "$OSCAR_MUSL_UNWIND" -L"$MESA/usr/lib" -lEGL "$MUSL" -Wl,--dynamic-linker=/lib/ld-musl-riscv64.so.1
LINK
cat > "$tools/cc" <<'CC'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in --target=*) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target riscv64-linux-musl -mcpu=baseline_rv64 "$@"
CC
cat > "$tools/ar" <<'AR'
#!/bin/sh
exec zig ar "$@"
AR
chmod +x "$tools/link-cc" "$tools/cc" "$tools/ar"
export CC_riscv64gc_unknown_linux_musl="$tools/cc"
export AR_riscv64gc_unknown_linux_musl="$tools/ar"
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_LINKER="$tools/link-cc"
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
cargo build --release --target riscv64gc-unknown-linux-musl --target-dir target/quakegl-musl -p oscar-quakegl --bin oscar-quakegl
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
"$objcopy" --strip-all target/quakegl-musl/riscv64gc-unknown-linux-musl/release/oscar-quakegl target/quakegl-musl/bin/oscar-quakegl
