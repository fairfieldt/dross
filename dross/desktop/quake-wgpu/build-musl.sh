#!/bin/sh
set -eu
cd "$(dirname "$0")"
case "${1:-x86_64}" in
 x86_64) quake_target=x86_64-unknown-linux-musl; quake_zig=x86_64-linux-musl; quake_loader=ld-musl-x86_64.so.1; quake_env=X86_64_UNKNOWN_LINUX_MUSL ;;
 riscv64) quake_target=riscv64gc-unknown-linux-musl; quake_zig=riscv64-linux-musl; quake_loader=ld-musl-riscv64.so.1; quake_env=RISCV64GC_UNKNOWN_LINUX_MUSL ;;
 *) echo 'Use x86_64 or riscv64' >&2; exit 1 ;;
esac
export OSCAR_QUAKE_ZIG="$quake_zig" OSCAR_QUAKE_LOADER="$quake_loader"
export OSCAR_MUSL_SHARED="${DROSS_MUSL_LIBC:-$PWD/../../target/rootfs/lib/ld-musl-x86_64.so.1}"
export OSCAR_MUSL_UNWIND="$(rustc --print sysroot)/lib/rustlib/${quake_target}/lib/self-contained/libunwind.a"
[ -f "$OSCAR_MUSL_SHARED" ] || { echo 'Build dross Linux rootfs first, or set DROSS_MUSL_LIBC' >&2; exit 1; }
mkdir -p target/tools target/bin
cat > target/tools/cc <<'CC'
#!/bin/sh
for arg in "$@"; do
 shift
 case "$arg" in -lc|-ldl|-lgcc_s) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target "$OSCAR_QUAKE_ZIG" -dynamic "$@" "$OSCAR_MUSL_UNWIND" "$OSCAR_MUSL_SHARED" -Wl,--dynamic-linker=/lib/$OSCAR_QUAKE_LOADER
CC
chmod +x target/tools/cc
export "CARGO_TARGET_${quake_env}_LINKER=$PWD/target/tools/cc"
export "CARGO_TARGET_${quake_env}_RUSTFLAGS=-C target-feature=-crt-static -C link-self-contained=no"
cargo build --release --target "$quake_target" --bins
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
for binary in oscar-quake-wgpu oscar-quake-wgpuaccept oscar-quake-wgpusession; do
 "$objcopy" --strip-all "target/$quake_target/release/$binary" "target/bin/$binary"
done
