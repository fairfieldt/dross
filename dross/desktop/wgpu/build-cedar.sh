#!/bin/sh
# RV64 dynamic-musl wgpu build for Cedar's native Mesa r600 path.
set -eu
cd "$(dirname "$0")/.."
: "${DROSS_MUSL_LIBC:?set DROSS_MUSL_LIBC to a retained riscv64 musl loader}"
export OSCAR_MUSL_SHARED="$DROSS_MUSL_LIBC"
export OSCAR_MUSL_UNWIND="$(rustc --print sysroot)/lib/rustlib/riscv64gc-unknown-linux-musl/lib/self-contained/libunwind.a"
[ -f "$OSCAR_MUSL_SHARED" ] && [ -f "$OSCAR_MUSL_UNWIND" ] || { echo 'Missing musl loader or riscv64 Rust target' >&2; exit 1; }
mkdir -p target/wgpu-cedar/tools target/wgpu-cedar/bin
cat > target/wgpu-cedar/tools/cc <<'CC'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in -lc|-ldl|-lgcc_s) ;; --target=*) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target riscv64-linux-musl -dynamic "$@" "$OSCAR_MUSL_UNWIND" "$OSCAR_MUSL_SHARED" -Wl,--dynamic-linker=/lib/ld-musl-riscv64.so.1
CC
chmod +x target/wgpu-cedar/tools/cc
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_LINKER="$PWD/target/wgpu-cedar/tools/cc"
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
cargo build --release --target riscv64gc-unknown-linux-musl --target-dir target/wgpu-cedar -p oscar-wgpu \
    --bin oscar-wgpu-cedarcheck --bin oscar-wgpucheck --bin oscar-wgpudraw
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
for binary in oscar-wgpu-cedarcheck oscar-wgpucheck oscar-wgpudraw; do
    "$objcopy" --strip-all "target/wgpu-cedar/riscv64gc-unknown-linux-musl/release/$binary" "target/wgpu-cedar/bin/$binary"
done
python3 - <<'PY'
from pathlib import Path
import hashlib, struct
for name in ('oscar-wgpu-cedarcheck', 'oscar-wgpucheck', 'oscar-wgpudraw'):
    path = Path('target/wgpu-cedar/bin') / name
    data = path.read_bytes()
    offset = struct.unpack_from('<Q', data, 32)[0]
    size, count = struct.unpack_from('<HH', data, 54)
    assert struct.unpack_from('<H', data, 18)[0] == 243, f'{path}: not RISC-V'
    assert any(struct.unpack_from('<I', data, offset+i*size)[0] == 3 for i in range(count)), f'{path}: missing PT_INTERP'
    print(hashlib.sha256(data).hexdigest(), path)
PY
