#!/bin/sh
# Builds all of dross from a tree stage-source.sh staged at /src, with no network: both Unix images, the ESP, the network-boot
# loader and a packaged test image. tests/whole.sh runs this in a guest and whole-check.sh on the host (with at-src.sh), so the
# two see the same paths. Fails at the first step that fails.
#   build-all.sh [STEP...]      only those steps: linux unix stage esp image
set -eu
cd "$(dirname "$0")/../.."
# BusyBox otherwise stamps its banner with the time it was built.
export SOURCE_DATE_EPOCH=0 ZIG_GLOBAL_CACHE_DIR=/src/zig-cache
linux() { ./build-linux.sh; }
unix() { python3 unix/build.py; }
stage() { python3 unix/stage-hw.py --host-key unix/target/test-hostkey --authorized-keys unix/target/test-client.pub; }
esp() { NETBOOT=1 PROFILE=release INIT_CONF=linux/qemu-init.conf ./build.sh; }
image() {
    set --
    # What linux/qemu-init.conf runs.
    for module in edutest posixtest ethd tbd gpud dyntest; do
        set -- "$@" --module "$module=target/esp/modules/$module"
    done
    python3 stage-image.py --out target/image --esp target/esp --features '' --init-conf linux/qemu-init.conf --rootfs target/linux/rootfs.tar "$@"
}
for s in ${*:-linux unix stage esp image}; do
    start=$(date +%s)
    echo "WHOLE $s: start"
    "$s"
    echo "WHOLE $s: ok in $(($(date +%s) - start)) s"
    free -k | sed -n 2p | sed 's/^/WHOLE memory: /'
done
