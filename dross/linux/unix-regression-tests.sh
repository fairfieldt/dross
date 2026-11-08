#!/bin/sh
# Source-built LP64 probes for RAM limits, virtual-space reuse and socket backpressure.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/linux-abi
for arch in x86_64 riscv64 aarch64; do
    for test in ram-sparse vm-reuse socket-fill memfd-growth; do
        zig cc -target "$arch-linux-musl" -static -O2 -Wall -Wextra -Werror \
            "linux/$test-test.c" -o "target/linux-abi/$test-$arch"
    done
done
