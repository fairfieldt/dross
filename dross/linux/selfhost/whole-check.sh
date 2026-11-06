#!/bin/sh
# Builds all of dross on Linux in the guest's root (host-root.sh) and on dross (tests/whole.sh), takes dross's out of the disk and
# boots it through the normal checks, and compares the two file by file. Fails at the first check that fails.
# Needs linux/selfhost/fetch.py and stage-source.sh, and a machine with KVM. Logs: target/selfhost/. The tree dross built is
# target/selfhost/guest/dross; the one built on Linux is target/selfhost/host-root/src/dross.
set -eu
cd "$(dirname "$0")/../.."
here=$PWD
d=target/selfhost
guest=$here/$d/guest/dross
sbin=${E2FSPROGS:-/usr/sbin}

rm -rf "$d/host-root"
linux/selfhost/host-root.sh /bin/sh /test/whole.sh > "$d/host-build.log" 2>&1
grep -q 'WHOLE: done' "$d/host-build.log"
grep -E 'WHOLE (.*ok in|peak)' "$d/host-build.log"

ROOT_MIB=${ROOT_MIB:-16384} TIMEOUT=${TIMEOUT:-28800} MEM=${MEM:-32G} linux/selfhost/run-test.sh whole.sh
grep -q 'WHOLE: done' "$d/whole.sh.log"
# Replays fsd's journal, which debugfs below would not read.
"$sbin/e2fsck" -fp "$d/root.img" || [ $? -eq 1 ]

rm -rf "$d/guest"
mkdir -p "$guest/target/netboot" "$guest/unix/target"
take() { # FILE_OR_DIRECTORY IN_THE_TREE, DIRECTORY IN $guest
    "$sbin/debugfs" -R "rdump /src/dross/$1 $guest/$2" "$d/root.img" > /dev/null 2>&1
    [ -e "$guest/$2/$(basename "$1")" ]
}
take target/esp target
take target/netboot/dross.efi target/netboot
take target/image target
take target/linux/rootfs.tar target
take unix/target/esp unix/target
for key in test-hostkey test-hostkey.pub test-client test-client.pub test-stranger test-stranger.pub; do
    take "unix/target/$key" unix/target
done
chmod 600 "$guest"/unix/target/test-hostkey "$guest"/unix/target/test-client "$guest"/unix/target/test-stranger
# Only the scripts that boot it come from here.
cp run-qemu.sh "$guest/"
cp -R stability "$guest/"
cp unix/run-qemu.sh unix/test.py "$guest/unix/"

boot() {
    log=$here/$d/$1.log
    shift
    "$@" > "$log" 2>&1 || { tail -20 "$log"; echo "whole check: failed: $*"; exit 1; }
    tail -1 "$log"
}
(cd "$guest" && PREBUILT=1 SMP=4 MEM=4G TIMEOUT=500 boot boot-esp ./run-qemu.sh)
(cd "$guest" && PREBUILT=1 NETBOOT=1 SMP=4 MEM=4G TIMEOUT=500 boot boot-netboot ./run-qemu.sh)
(cd "$guest" && PREBUILT=1 SSH_PORT=${SSH_PORT:-2297} boot boot-unix unix/run-qemu.sh)
# The packaged image, which run-qemu.sh boots as it would a network-boot loader.
image=$here/$d/guest-image
rm -rf "$image"
mkdir -p "$image/target/netboot"
cp "$guest/target/image/BOOTX64.EFI" "$image/target/netboot/dross.efi"
cp run-qemu.sh "$image/"
cp -R stability "$image/"
(cd "$image" && PREBUILT=1 NETBOOT=1 SMP=4 MEM=4G TIMEOUT=500 boot boot-image ./run-qemu.sh)

python3 -I linux/selfhost/compare.py "$guest" "$d/host-root/src/dross" > "$d/compare.log" || { grep -v "^same" "$d/compare.log"; exit 1; }
tail -1 "$d/compare.log"
echo "whole check: dross built all of dross, booted it, and it matches the same build on Linux"
