#!/bin/sh
# Builds the kernel on dross and on this machine, and fails unless the two are byte for byte the same. Then boots the
# kernel dross built and has it build itself, with the same requirement. Log: target/selfhost/kernel-check.log.
set -eu
cd "$(dirname "$0")/../.."
d=target/selfhost
source=$PWD/$d/source/src
built=x86_64-unknown-none/release/dross
inside() { # NAME: boot, build the kernel, take it out of the disk.
    linux/selfhost/run-test.sh ladder.sh kernel
    /usr/sbin/debugfs -R "dump /src/dross/target/$built $d/$1" "$d/root.img"
    sha256sum "$d/$1"
}
(cd "$source/dross" && cargo build --offline --release -p dross --target x86_64-unknown-none \
    --config "target.x86_64-unknown-none.rustflags=[\"--remap-path-prefix=$source=/s\"]" && cp "target/$built" ../../../host-kernel && rm -rf target)
sha256sum "$d/host-kernel"
inside stage1-kernel
cmp "$d/host-kernel" "$d/stage1-kernel"
KERNEL=$d/stage1-kernel inside stage2-kernel
cmp "$d/host-kernel" "$d/stage2-kernel"
echo "kernel check: dross built its own kernel, twice, the same as the host's"
