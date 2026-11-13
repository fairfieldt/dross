#!/bin/sh
# oscar-quake: a dynamic musl program, as Mesa's libraries need. Writes ../target/quake-musl/bin/oscar-quake.
set -eu
cd "$(dirname "$0")/.."
python3 ../deck/fetch-mesa.py >/dev/null
mesa="$PWD/../target/deck-mesa/rootfs"
export OSCAR_MUSL_SHARED="$mesa/lib/ld-musl-x86_64.so.1"
export OSCAR_MUSL_UNWIND="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libunwind.a"
export OSCAR_VULKAN_LIBRARY="$mesa/usr/lib/libvulkan.so.1"
tools="$PWD/target/quake-musl/tools"
mkdir -p "$tools" target/quake-musl/bin

# vkQuake needs newer Vulkan headers than any packaged here.
headers=target/quake-musl/vulkan-headers
python3 quake/fetch-vulkan-headers.py "$headers" >/dev/null
export OSCAR_VULKAN_HEADERS="$PWD/$headers/include"

# Rust links through this one: the shared musl, for dlopen, as in gpu/build-musl.sh.
cat > "$tools/link-cc" <<'LINK'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in -lc|-ldl|-lgcc_s) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target x86_64-linux-musl -dynamic "$@" "$OSCAR_MUSL_UNWIND" "$OSCAR_MUSL_SHARED" -Wl,--dynamic-linker=/lib/ld-musl-x86_64.so.1
LINK
cat > "$tools/cc" <<'CC'
#!/bin/sh
for arg in "$@"; do
    shift
    case "$arg" in --target=*) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target x86_64-linux-musl "$@"
CC
cat > "$tools/ar" <<'AR'
#!/bin/sh
exec zig ar "$@"
AR
chmod +x "$tools/link-cc" "$tools/cc" "$tools/ar"
export CC_x86_64_unknown_linux_musl="$tools/cc"
export AR_x86_64_unknown_linux_musl="$tools/ar"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$tools/link-cc"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=-crt-static -C link-self-contained=no'
cargo build --release --target x86_64-unknown-linux-musl --target-dir target/quake-musl -p oscar-quake --features engine --bin oscar-quake
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
"$objcopy" --strip-all target/quake-musl/x86_64-unknown-linux-musl/release/oscar-quake target/quake-musl/bin/oscar-quake
