#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/personality
zig cc -target x86_64-linux-musl -O2 -ffreestanding -fno-builtin -fno-stack-protector -mno-red-zone -fno-pic -fno-pie -nostdlib -static -Wall -Wextra -Werror user/personality-test/start.S user/personality-test/fixture.c -o target/personality/personality-fixture
