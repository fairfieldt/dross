#!/bin/sh
# fcntl locks on a disposable image (linux/rwfs/locktest.c), on the disk and in the RAM tree.
set -eu
cd "$(dirname "$0")/../.."
d=target/locktest
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
mkdir -p "$d"
rm -f "$d/disk.img"
"$sbin/mkfs.ext4" -q -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/disk.img" 64M
zig cc -target x86_64-linux-musl -static -O2 -UNDEBUG linux/rwfs/locktest.c -o target/linux/locktest
cat > "$d/init.conf" <<CONF
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
check locktest 0 /disk
check locktest 0 /tmp
reboot
CONF
KERNEL_FEATURES=unix PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-180} INIT_CONF="$d/init.conf" ./run-qemu.sh \
    -drive if=none,id=stick,format=raw,file="$d/disk.img" -device usb-storage,bus=xhci.0,drive=stick > "$d/run.log" 2>&1 || { grep -E "locktest: FAIL|panic|init:" "$d/run.log" | tail -25 | cut -c1-130; exit 1; }
! grep "locktest: FAIL" "$d/run.log"
grep -c "locktest: ok" "$d/run.log"
[ "$(grep -c 'locktest: passed' "$d/run.log")" = 2 ]
"$sbin/e2fsck" -fn "$d/disk.img" | tail -1
echo "lock test: ok"
