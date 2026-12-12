#!/bin/sh
# Cross-compile source against each supported Linux ABI's musl headers.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/linux-abi
for arch in x86_64 riscv64 aarch64 x86; do
    zig cc -target "$arch-linux-musl" -static -O2 -UNDEBUG -Wall -Wextra -Werror \
        linux/abi-test.c -o "target/linux-abi/$arch"
done
