#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/linux-abi
zig cc -target riscv64-linux-musl -static -O2 -UNDEBUG -Wall -Wextra -Werror -pthread \
    linux/rv-signal-test.c -o target/linux-abi/rv-signal
