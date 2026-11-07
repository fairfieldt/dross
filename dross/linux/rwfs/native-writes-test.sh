#!/bin/sh
# A Linux program and a native one on one mount: linux/rwfs/nativewrites.c and user/filetest's writer. On a disposable image.
set -eu
cd "$(dirname "$0")/../.."
d=target/nativewrites
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
mkdir -p "$d/tree/docs"
rm -f "$d/disk.img"
"$sbin/mkfs.ext4" -q -b 4096 -O ^orphan_file,^metadata_csum_seed -d "$d/tree" "$d/disk.img" 64M
zig cc -target x86_64-linux-musl -static -O2 -UNDEBUG linux/rwfs/nativewrites.c -o target/linux/nativewrites
cargo build -p filetest --target x86_64-unknown-none --release
cat > "$d/init.conf" <<CONF
channel disk
channel files
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service @files=files %writable=1 %files-root=/docs %epoch=\$boot-epoch
native filetest @files=files %phase=writer
check nativewrites 0 /disk/docs
reboot
CONF
status=0
FILETEST=1 PROFILE=release SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-120} INIT_CONF="$d/init.conf" ./run-qemu.sh \
    -drive if=none,id=stick,format=raw,file="$d/disk.img" -device usb-storage,bus=xhci.0,drive=stick > "$d/run.log" 2>&1 || status=$?
grep -E "nativewrites: (FAIL|FAILED|ok$)|filetest: (FAIL|[0-9]+ failed)" "$d/run.log" | cut -c1-150
exit $status
