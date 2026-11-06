#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
arch=${1:-x86_64}
case "$arch" in
    x86_64) out=target/personality; arch_flags=-mno-red-zone ;;
    riscv64) out=target/personality-rv64; arch_flags= ;;
    aarch64) out=target/personality-aarch64; arch_flags= ;;
    *) echo 'usage: build-fixture.sh [x86_64|riscv64|aarch64]' >&2; exit 2 ;;
esac
mkdir -p "$out"
zig cc -target "$arch-linux-musl" -O2 -ffreestanding -fno-builtin -fno-stack-protector $arch_flags -fno-pic -fno-pie -nostdlib -static -Wall -Wextra -Werror user/personality-test/start.S user/personality-test/fixture.c -o "$out/personality-fixture"
