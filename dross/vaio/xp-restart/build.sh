#!/bin/sh
# Builds the XP kernel drivers vaio/xp.py loads, DrossRestart (drossrst.c, for `boot`) and DrossProbe (drossprb.c,
# for `probe`), into target/i586/xp-restart/.
# Needs mingw-w64's i686 compiler (Homebrew's mingw-w64, Debian's gcc-mingw-w64-i686) and its DDK headers.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$here/../../target/i586/xp-restart
mkdir -p "$out"
# The DDK headers sit beside the import libraries: lib/libntoskrnl.a, include/ddk/ntddk.h.
ddk=$(dirname "$(i686-w64-mingw32-gcc -print-file-name=libntoskrnl.a)")/../include/ddk
for driver in drossrst drossprb; do
    i686-w64-mingw32-gcc -std=c99 -O2 -Wall -Wextra -Werror -march=i586 -ffreestanding -fno-stack-protector \
        -fno-asynchronous-unwind-tables -nostdlib -shared -I"$ddk" \
        -Wl,--subsystem,native -Wl,--entry,_DriverEntry@8 -Wl,--image-base,0x10000 \
        -Wl,--file-alignment,0x200 -Wl,--section-alignment,0x1000 \
        -o "$out/$driver.sys" "$here/$driver.c" -lntoskrnl -lhal
    echo "$out/$driver.sys"
done
