#!/bin/sh
# Runs a command in the guest's root, unpacked on this Linux machine in a user namespace: the same programs at the same
# paths, as a baseline for what dross builds. The musl toolchain's crate hashes differ from the host toolchain's, since
# Cargo hashes rustc's version, host included.
#   linux/selfhost/host-root.sh COMMAND...      the root is target/selfhost/host-root, made once
set -eu
cd "$(dirname "$0")/../.."
d=$PWD/target/selfhost
root=$d/host-root
if [ ! -f "$root/.done" ]; then
    rm -rf "$root"
    mkdir -p "$root"
    for tar in target/linux/rootfs.tar "$d/rust.tar" "$d/alpine-cc.tar"; do
        tar -xf "$tar" -C "$root" --no-same-owner
    done
    cp -a "$d/source/." "$root/"
    cp -a linux/selfhost/work "$root/work"
    cp -a linux/selfhost/tests "$root/test"
    mkdir -p "$root/work/tmp" "$root/proc" "$root/dev" "$root/sys" "$root/tmp" "$root/run"
    touch "$root/.done"
fi
exec unshare -r -m --fork sh -c 'root=$1; shift; mount --rbind /proc "$root/proc" && mount --rbind /dev "$root/dev" && exec /usr/sbin/chroot "$root" "$@"' sh "$root" "$@"
