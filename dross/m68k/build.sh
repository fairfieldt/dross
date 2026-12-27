#!/usr/bin/env bash
# Called by cargo xtask image q800 with the generated Dross ABI include dir.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$1
headers=$2
cc=${M68K_CC:-m68k-elf-gcc}
command -v "$cc" >/dev/null || { echo "q800: install m68k-elf-gcc or set M68K_CC" >&2; exit 1; }
"$cc" --version
: "${DROSS_SOURCE_SHA:?missing --source}"
[[ $DROSS_SOURCE_SHA =~ ^[0-9a-fA-F]{40}$ ]] || { echo "q800: --source must be a git SHA" >&2; exit 1; }
flags=(-DDROSS_SOURCE_SHA=\""$DROSS_SOURCE_SHA"\" -m68040 -msoft-float -Os -g -ffreestanding -fno-pie -fno-stack-protector -nostdlib -static
       -Wall -Wextra -Werror -I m68k -I "$headers" -Wl,--build-id=none)
"$cc" "${flags[@]}" -Wl,-T,m68k/kernel/link.ld m68k/kernel/{start.S,main.c,quadra.c,mmu.c,elf.c} -o "$out/kernel.elf"
"$cc" "${flags[@]}" -Wl,-T,m68k/user/link.ld m68k/user/{start.S,shell.c} -o "$out/init.elf"
