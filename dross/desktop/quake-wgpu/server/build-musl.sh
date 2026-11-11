#!/bin/sh
# Build the renderer-free dedicated engine as a dynamic musl Oscar process.
set -eu
cd "$(dirname "$0")"
case "${1:-x86_64}" in
    x86_64) server_arch=x86_64; rust_target=x86_64-unknown-linux-musl; zig_target=x86_64-linux-musl ;;
    aarch64) server_arch=aarch64; rust_target=aarch64-unknown-linux-musl; zig_target=aarch64-linux-musl ;;
    riscv64) server_arch=riscv64; rust_target=riscv64gc-unknown-linux-musl; zig_target=riscv64-linux-musl ;;
    *) echo 'Usage: build-musl.sh [x86_64|aarch64|riscv64]' >&2; exit 2 ;;
esac
export OSCAR_SERVER_ZIG_TARGET="$zig_target"
export OSCAR_SERVER_LIBC="${DROSS_MUSL_LIBC:-$PWD/../../../target/rootfs/lib/ld-musl-$server_arch.so.1}"
export OSCAR_SERVER_UNWIND="$(rustc --print sysroot)/lib/rustlib/$rust_target/lib/self-contained/libunwind.a"
[ -f "$OSCAR_SERVER_LIBC" ] && [ -f "$OSCAR_SERVER_UNWIND" ] || { echo 'Set DROSS_MUSL_LIBC to a matching retained musl loader and install the Rust target' >&2; exit 1; }
output="${OSCAR_SERVER_OUT:-$PWD/target/musl-$server_arch}"
mkdir -p "$output/tools" "$output/bin"
cat > "$output/tools/c-compiler" <<'CC'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in --target=*) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target "$OSCAR_SERVER_ZIG_TARGET" "$@"
CC
cat > "$output/tools/linker" <<'CC'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in
        -lc|-ldl|-lgcc_s) ;;
        -Wl,--fix-cortex-a53-843419)
            # Same AArch64 Zig frontend rule as quakegl/build-musl.sh.
            [ "$OSCAR_SERVER_ZIG_TARGET" = aarch64-linux-musl ] || set -- "$@" "$arg"
            ;;
        *) set -- "$@" "$arg" ;;
    esac
done
exec zig cc -target "$OSCAR_SERVER_ZIG_TARGET" -dynamic "$@" "$OSCAR_SERVER_UNWIND" "$OSCAR_SERVER_LIBC" -Wl,--dynamic-linker=/lib/ld-musl-${OSCAR_SERVER_ZIG_TARGET%%-linux-musl}.so.1
CC
cat > "$output/tools/ar" <<'AR'
#!/bin/sh
exec zig ar "$@"
AR
chmod +x "$output/tools/c-compiler" "$output/tools/linker" "$output/tools/ar"
case "$server_arch" in
    x86_64)
        export CC_x86_64_unknown_linux_musl="$output/tools/c-compiler"
        export AR_x86_64_unknown_linux_musl="$output/tools/ar"
        export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$output/tools/linker"
        export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
        ;;
    riscv64)
        export CC_riscv64gc_unknown_linux_musl="$output/tools/c-compiler"
        export AR_riscv64gc_unknown_linux_musl="$output/tools/ar"
        export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_LINKER="$output/tools/linker"
        export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
        ;;
    aarch64)
        export CC_aarch64_unknown_linux_musl="$output/tools/c-compiler"
        export AR_aarch64_unknown_linux_musl="$output/tools/ar"
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$output/tools/linker"
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
        ;;
esac
cargo build --release --target "$rust_target" --target-dir "$output"
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
"$objcopy" --strip-all "$output/$rust_target/release/oscar-quakeserver" "$output/bin/oscar-quakeserver"
python3 - "$output/bin/oscar-quakeserver" <<'PY'
import hashlib,struct,sys
from pathlib import Path
path=Path(sys.argv[1]);data=path.read_bytes()
offset=struct.unpack_from('<Q',data,32)[0];size,count=struct.unpack_from('<HH',data,54)
assert any(struct.unpack_from('<I',data,offset+i*size)[0]==3 for i in range(count)), 'missing PT_INTERP'
print(hashlib.sha256(data).hexdigest(),path)
PY
