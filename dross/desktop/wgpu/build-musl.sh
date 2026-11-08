#!/bin/sh
# Dynamic musl is required for the Vulkan loader and Mesa's driver libraries.
set -eu
cd "$(dirname "$0")/.."
export OSCAR_MUSL_SHARED="${DROSS_MUSL_LIBC:-$PWD/../target/rootfs/lib/ld-musl-x86_64.so.1}"
export OSCAR_MUSL_UNWIND="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libunwind.a"
[ -f "$OSCAR_MUSL_SHARED" ] || { echo 'Build dross Linux rootfs first, or set DROSS_MUSL_LIBC' >&2; exit 1; }
mkdir -p target/wgpu-musl/tools target/wgpu-musl/bin
cat > target/wgpu-musl/tools/cc <<'CC'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in -lc|-ldl|-lgcc_s) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target x86_64-linux-musl -dynamic "$@" "$OSCAR_MUSL_UNWIND" "$OSCAR_MUSL_SHARED" -Wl,--dynamic-linker=/lib/ld-musl-x86_64.so.1
CC
chmod +x target/wgpu-musl/tools/cc
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$PWD/target/wgpu-musl/tools/cc"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
cargo build --release --target x86_64-unknown-linux-musl --target-dir target/wgpu-musl -p oscar-wgpu --bins
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
for binary in oscar-wgpucheck oscar-wgpudraw oscar-wgpuaccept oscar-wgpurun; do
    "$objcopy" --strip-all "target/wgpu-musl/x86_64-unknown-linux-musl/release/$binary" "target/wgpu-musl/bin/$binary"
done
python3 - <<'PY'
from pathlib import Path
import hashlib, struct
for name in ('oscar-wgpucheck', 'oscar-wgpudraw', 'oscar-wgpuaccept', 'oscar-wgpurun'):
    path = Path('target/wgpu-musl/bin') / name
    data = path.read_bytes()
    offset = struct.unpack_from('<Q', data, 32)[0]
    size, count = struct.unpack_from('<HH', data, 54)
    assert any(struct.unpack_from('<I', data, offset+i*size)[0] == 3 for i in range(count)), f'{path}: missing PT_INTERP'
    print(hashlib.sha256(data).hexdigest(), path)
PY
