#!/usr/bin/env bash
# Build the shared Dross kernel and native Oscar desktop on Quadra 800.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$1
root=$PWD
target="$root/m68k/toolchain/m68040-dross.json"
exports=$(python3 m68k/toolchain/environment.py --shell)
eval "$exports"
cc=m68k-elf-gcc
work="$CARGO_TARGET_DIR/objects"
flags=(-m68040 -msoft-float -Os -ffreestanding -fno-pie -fno-stack-protector -Wall -Wextra -Werror)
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
build=(cargo build --locked --release
       -Zjson-target-spec -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --target "$target")
"${build[@]}" -p init -p q800-console -p q800-input -p q800-audio -p q800-scsi -p fsd -p dross-serviced
bin="$CARGO_TARGET_DIR/m68040-dross/release"
python3 m68k/desktop.py "$out" "$bin"
for source in kernel/src/platform/q800/entry.S kernel/src/arch/m68k/{context,trap}.S; do
    "$cc" "${flags[@]}" -c "$source" -o "$work/$(basename "${source%.S}").o"
done
set_link_objects "$work"/{entry,context,trap,quadra}.o
"${build[@]}" -p dross
cp "$bin/dross" "$out/kernel.elf"
