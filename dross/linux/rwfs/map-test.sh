#!/bin/sh
# Shared file mappings, in two boots of a disposable image: linux/rwfs/maptest.c.
set -eu
cd "$(dirname "$0")/../.."
d=target/maptest
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
mkdir -p "$d"
rm -f "$d/disk.img"
"$sbin/mkfs.ext4" -q -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/disk.img" 64M
zig cc -target x86_64-linux-musl -static -O2 -UNDEBUG linux/rwfs/maptest.c -o target/linux/maptest
for phase in "" verify; do
    cat > "$d/init.conf" <<CONF
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
check maptest 0 /disk $phase
reboot
CONF
    KERNEL_FEATURES=unix PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-180} INIT_CONF="$d/init.conf" ./run-qemu.sh \
        -drive if=none,id=stick,format=raw,file="$d/disk.img" -device usb-storage,bus=xhci.0,drive=stick > "$d/run$phase.log" 2>&1 || { tail -30 "$d/run$phase.log"; exit 1; }
    ! grep -E "maptest: FAIL" "$d/run$phase.log"
    grep -c "maptest: ok " "$d/run$phase.log"
done
python3 user/fsd/tests/check-recovery.py "$d/disk.img" | tail -1
