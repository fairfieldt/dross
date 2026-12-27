#!/usr/bin/env bash
# Build the actual Dross kernel, native init, and the board console service.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$1
root=$PWD
target="$root/m68k/toolchain/m68040-dross.json"
export RUSTC_WRAPPER="$root/m68k/toolchain/rustc-wrapper.sh"
cc=m68k-elf-gcc
toolchain=nightly-2026-12-12
compiler=$(rustc "+$toolchain" --version --verbose)
printf '%s\n' "$compiler"
grep -qx 'commit-hash: cb1dc3302d6e598161c726988f4a6257fe5f2a74' <<< "$compiler"
grep -qx 'host: aarch64-apple-darwin' <<< "$compiler"
lib="$root/target/q800-llvm/build-e7dd336e0f78/lib/libLLVM.dylib"
version=e7dd336e0f78-$(shasum -a 256 m68k/toolchain/frame-index.patch | cut -c1-12)
if [[ ! -f "$lib" || ! -f "$(dirname "$lib")/../patch.version" ]] \
   || [[ $(cat "$(dirname "$lib")/../patch.version") != "$version" ]]; then
    python3 m68k/toolchain/llvm.py
fi
export CARGO_TARGET_DIR="$root/target/q800-shared/$version"
work="$CARGO_TARGET_DIR/objects"
mkdir -p "$work"
flags=(-m68040 -msoft-float -Os -ffreestanding -fno-pie -fno-stack-protector -Wall -Wextra -Werror)
"$cc" "${flags[@]}" -c m68k/toolchain/atomic64.c -o "$work/atomic64.o"
"$cc" "${flags[@]}" -c m68k/toolchain/rt.S -o "$work/rt.o"
"$cc" "${flags[@]}" -c m68k/kernel/quadra.c -o "$work/quadra.o"
set_link_objects() {
    local encoded
    local flags=()
    local argument
    for argument in -m68040 -msoft-float -nostdlib -Wl,--build-id=none "$work/atomic64.o" "$@"; do
        flags+=(-C "link-arg=$argument")
    done
    printf -v encoded '%s\x1f' "${flags[@]}"
    export CARGO_ENCODED_RUSTFLAGS=${encoded%$'\x1f'}
}
build=(cargo "+$toolchain" build --locked --release
       -Zjson-target-spec -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --target "$target")
set_link_objects "$work/rt.o"
"${build[@]}" -p init -p q800-console
bin="$CARGO_TARGET_DIR/m68040-dross/release"
# Keep loadable sections, symbol tables and DWARF in target/, not in guest RAM.
for name in init q800-console; do
    m68k-elf-objcopy --strip-debug "$bin/$name" "$work/$name"
done
python3 rv64/pack.py "$out/boot.bundle" "init=$work/init" \
    "q800-console=$work/q800-console" init.conf=m68k/init.conf
for source in kernel/src/platform/q800/entry.S kernel/src/arch/m68k/{context,trap}.S; do
    "$cc" "${flags[@]}" -c "$source" -o "$work/$(basename "${source%.S}").o"
done
set_link_objects "$work"/{entry,context,trap,quadra}.o
"${build[@]}" -p dross
cp "$bin/dross" "$out/kernel.elf"
