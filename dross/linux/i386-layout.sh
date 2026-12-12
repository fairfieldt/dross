#!/bin/sh
# Hold i386-layout.c to the headers of both kinds of program: Linux's own, then musl's.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/linux-abi
musl="$(zig env | sed -n 's/.*"lib_dir": "\(.*\)".*/\1/p')/libc/musl/src/internal"
for arch in x86 x86_64; do
    zig cc -target "$arch-linux-musl" -c -Wall -Wextra -Werror \
        linux/i386-layout.c -o "target/linux-abi/i386-layout-$arch.o"
    zig cc -target "$arch-linux-musl" -c -Wall -Wextra -Werror -DLIBC -I"$musl" \
        linux/i386-layout.c -o "target/linux-abi/i386-layout-$arch-libc.o"
done
echo "i386-layout: headers agree"
