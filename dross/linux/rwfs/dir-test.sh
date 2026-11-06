#!/bin/sh
# Scanning a directory while it changes (linux/rwfs/dirtest.c), in two boots of a disposable image, so the second finds
# everything on the disk, as a build tree from an earlier boot; made and used up in one boot too, and in the RAM tree.
set -eu
cd "$(dirname "$0")/../.."
d=target/dirtest
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
mkdir -p "$d"
rm -f "$d/disk.img"
"$sbin/mkfs.ext4" -q -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/disk.img" 256M
zig cc -target x86_64-linux-musl -static -O2 -UNDEBUG linux/rwfs/dirtest.c -o target/linux/dirtest
boot() {
    { cat <<CONF
check-timeout 600000
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
CONF
      printf '%s\n' "$@"
      echo reboot; } > "$d/init.conf"
    PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-400} INIT_CONF="$d/init.conf" ./run-qemu.sh \
        -drive if=none,id=stick,format=raw,file="$d/disk.img" -device usb-storage,bus=xhci.0,drive=stick > "$d/$phase.log" 2>&1 || { grep -E "dirtest: (FAIL|index)|panic|init:" "$d/$phase.log" | tail -25 | cut -c1-150; exit 1; }
    ! grep "dirtest: FAIL" "$d/$phase.log"
}
phase=make boot "check dirtest 0 /disk/cold make 3000"
phase=scan boot "check dirtest 0 /disk/cold scan 3000" "check dirtest 0 /disk/warm make 3000" "check dirtest 0 /disk/warm scan 3000" "check dirtest 0 /tmp/dirs make 300" "check dirtest 0 /tmp/dirs scan 300"
[ "$(grep -c 'dirtest: passed' "$d/scan.log")" = 3 ]
python3 user/fsd/tests/check-recovery.py "$d/disk.img" | tail -1
echo "dir test: ok"
