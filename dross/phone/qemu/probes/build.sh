#!/bin/sh
# Builds the probes into dross/target/qemu-probes/. LLVM and LLD come from Homebrew.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$here/../../../target/qemu-probes
llvm=/opt/homebrew/opt/llvm/bin
lld=$(ls -d /opt/homebrew/opt/lld*/bin/ld.lld | tail -1)
mkdir -p "$out"
for src in "$here"/*.c; do
    name=$(basename "$src" .c)
    [ "$name" = common ] && continue
    "$llvm/clang" --target=aarch64-none-elf -O1 -g -ffreestanding -fno-builtin \
        -fno-stack-protector -fno-pic -mgeneral-regs-only -mstrict-align -nostdlib \
        -static -Wall -Wextra -Werror -Wno-unused-parameter -c "$src" -o "$out/$name.o"
    "$llvm/clang" --target=aarch64-none-elf -O1 -g -ffreestanding -fno-builtin \
        -fno-stack-protector -fno-pic -mgeneral-regs-only -mstrict-align -nostdlib \
        -static -Wall -Wextra -Werror -Wno-unused-parameter -c "$here/common.c" -o "$out/common.o"
    "$llvm/clang" --target=aarch64-none-elf -c "$here/start.S" -o "$out/start.o"
    "$lld" -T "$here/link.ld" "$out/start.o" "$out/common.o" "$out/$name.o" -o "$out/$name.elf"
    "$llvm/llvm-objcopy" -O binary "$out/$name.elf" "$out/$name.bin"
done
