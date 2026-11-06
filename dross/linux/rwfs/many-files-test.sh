#!/bin/sh
# More files open at once than fsd used to allow (linux/rwfs/manyfiles.c), in a disposable image, then a check of the disk.
#   COUNT=2000 linux/rwfs/many-files-test.sh
set -eu
cd "$(dirname "$0")/../.."
d=target/manyfiles
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
mkdir -p "$d"
rm -f "$d/disk.img"
"$sbin/mkfs.ext4" -q -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/disk.img" 256M
zig cc -target x86_64-linux-musl -static -O2 linux/rwfs/manyfiles.c -o target/linux/manyfiles
cat > "$d/init.conf" <<CONF
check-timeout 600000
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
check manyfiles 0 /disk/many ${COUNT:-2000}
reboot
CONF
PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-400} INIT_CONF="$d/init.conf" ./run-qemu.sh \
    -drive if=none,id=stick,format=raw,file="$d/disk.img" -device usb-storage,bus=xhci.0,drive=stick > "$d/test.log" 2>&1 || { grep -E "manyfiles|panic" "$d/test.log"; exit 1; }
grep -q 'manyfiles: passed' "$d/test.log"
grep 'manyfiles: ' "$d/test.log" | grep -v 'ok$'
python3 user/fsd/tests/check-recovery.py "$d/disk.img" | tail -1
echo "many files test: ok"
