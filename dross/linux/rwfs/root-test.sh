#!/bin/sh
# A root on disk, in two boots of a disposable image: ordinary tools as root (roottree/test/tools.sh), persistence across
# a reboot, then e2fsck. Needs the staged Unix userland (unix/stage-hw.py) for the root's files.
set -eu
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
cd "$(dirname "$0")/../.."
d=target/roottest
mkdir -p "$d"
rm -rf "$d/extra"
mkdir -p "$d/extra/test" "$d/extra/usr/bin"
zig cc -target x86_64-linux-musl -static -O2 linux/rwfs/ptykeys.c -o "$d/extra/test/ptykeys"
zig cc -target x86_64-linux-musl -static -O2 linux/rwfs/maptest.c -o "$d/extra/test/maptest"
cp target/linux/dyntest "$d/extra/usr/bin/dyntest"
python3 linux/mkroot.py "$d/root.img" 512 target/linux/rootfs.tar linux/rwfs/roottree "$d/extra"
for phase in write verify; do
    cat > "$d/init.conf" <<CONF
check-timeout 600000
channel disk
channel rootup
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=\$boot-epoch
root rootfs rootup 30000
check /bin/busybox 0 sh /test/tools.sh $phase
reboot
CONF
    KERNEL_FEATURES=unix PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-180} INIT_CONF="$d/init.conf" ./run-qemu.sh \
        -drive if=none,id=stick,format=raw,file="$d/root.img" -device usb-storage,bus=xhci.0,drive=stick > "$d/$phase.log" 2>&1 || { grep -E "tools:|root|init:|panic|fault" "$d/$phase.log" | tail -30 | cut -c1-140; exit 1; }
    ! grep "tools: FAIL" "$d/$phase.log"
    grep -c "tools: ok" "$d/$phase.log"
    grep -q "tools: passed" "$d/$phase.log"
    # A planned reboot leaves a clean disk.
    state=$("$sbin/dumpe2fs" -h "$d/root.img" 2>/dev/null)
    echo "$state" | grep -q "Filesystem state: *clean" || { echo "$phase: not marked clean"; exit 1; }
    ! echo "$state" | grep -q needs_recovery || { echo "$phase: journal left to replay"; exit 1; }
    "$sbin/e2fsck" -fn "$d/root.img" > "$d/$phase.fsck" || { cat "$d/$phase.fsck"; exit 1; }
done
python3 user/fsd/tests/check-recovery.py "$d/root.img" | tail -1
echo "root test: ok"
