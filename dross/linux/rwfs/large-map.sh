#!/bin/sh
# How a program mapping a large file does, and what lookups beside it see, on a disposable image.
#   usage: linux/rwfs/large-map.sh IMAGE ro|rw      (IMAGE from `linux/rwfs/large-map.sh make IMAGE MIB`)
set -eu
cd "$(dirname "$0")/../.."
sbin=/opt/homebrew/opt/e2fsprogs/sbin
if [ "$1" = make ]; then
    tree=$2.tree
    rm -rf "$tree"; mkdir -p "$tree/big"
    python3 -I - "$tree/big/model" "$3" <<'PY'
import sys
block = bytes(range(256)) * (1 << 12)
with open(sys.argv[1], 'wb') as f:
    for i in range(int(sys.argv[2])):
        f.write(block[i % 256:] + block[:i % 256])
PY
    for i in 1 2 3 4 5 6 7 8; do echo "$i" > "$tree/big/small$i"; done
    "$sbin/mkfs.ext4" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed -E lazy_itable_init=0 -d "$tree" "$2" "$(($3 + 512))M"
    rm -rf "$tree"
    exit 0
fi
image=$1
d=target/largemap
mkdir -p "$d"
zig cc -target x86_64-linux-musl -static -O2 linux/rwfs/maptest.c -o target/linux/maptest
writable=""
[ "$2" = rw ] && writable=" %writable=1"
cat > "$d/init.conf" <<CONF
check-timeout 3000000
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service$writable
check maptest 0 /disk/big/model large
reboot
CONF
KERNEL_FEATURES=unix PROFILE=release SMP=${SMP:-4} MEM=${MEM:-10G} TIMEOUT=${TIMEOUT:-1500} INIT_CONF="$d/init.conf" ./run-qemu.sh \
    -drive if=none,id=stick,format=raw,file="$image" -device usb-storage,bus=xhci.0,drive=stick > "$d/run-$2.log" 2>&1 || { tail -12 "$d/run-$2.log"; exit 1; }
grep "maptest: " "$d/run-$2.log" | grep -v INFO | sed 's/.*maptest: maptest: /  /'
