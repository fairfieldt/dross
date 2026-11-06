#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/linux-abi
zig cc -target aarch64-linux-musl -static -O2 -UNDEBUG -Wall -Wextra -Werror -pthread \
    linux/a64-signal-test.c -o target/linux-abi/a64-signal
