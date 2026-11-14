#!/bin/sh
# Read-only block image of hallow's USB data disk, moved to pinkerton, onto voyage:/storage over SSH (the disk holds
# the user's files, so the copy goes encrypted, not by lan-copy). Never mounts, repairs or ejects it: macOS can't
# mount ext4, and its "not readable" dialog is answered Ignore. The console user owns a removable disk's raw device,
# so no sudo. Two read passes: what voyage received, the file it wrote and a second read must hash the same.
# Usage: image-data-disk.sh DEST_NAME   (writes voyage:/storage/hallow-data-disk/DEST_NAME.img and .sha256)
set -eu
name=$1
bytes=128000000000   # the Cruzer: 250,000,000 blocks of 512 bytes
dest=/storage/hallow-data-disk
stop() { echo "STOP: $*"; exit 1; }
disk=""
for d in $(diskutil list external physical | awk '/^\/dev\/disk/{print $1}'); do
    size=$(diskutil info -plist "$d" | plutil -extract TotalSize raw -o - -)
    [ "$size" = "$bytes" ] && { [ -z "$disk" ] || stop "two disks of $bytes bytes"; disk=$d; }
done
[ -n "$disk" ] || stop "no external disk of $bytes bytes"
raw=/dev/r${disk#/dev/}
diskutil list "$disk"
diskutil info "$disk" | grep -E "Device / Media Name|Protocol|Removable Media|Mounted"
part=$(diskutil info -plist "${disk}s2" | plutil -extract TotalSize raw -o - -)
[ "$part" -gt 100000000000 ] || stop "partition 2 is $part bytes, not the ext4 data partition"
mount | grep -q "^${disk}" && stop "$disk has something mounted"
ssh -o BatchMode=yes voyage.tdf.sh "mkdir -p $dest && test ! -e $dest/$name.img" || stop "voyage:$dest/$name.img exists"
echo "imaging $raw ($bytes bytes) to voyage:$dest/$name.img"
start=$(date +%s)
first=$(dd if="$raw" bs=4m 2>/dev/null | ssh -o BatchMode=yes voyage.tdf.sh "tee $dest/$name.img | sha256sum" | cut -d' ' -f1)
echo "read 1 (as voyage received it): $first in $(( $(date +%s) - start )) s"
there=$(ssh -o BatchMode=yes voyage.tdf.sh "stat -c %s $dest/$name.img; sha256sum $dest/$name.img | cut -d' ' -f1" | tr '\n' ' ')
echo "voyage file: $there"
[ "$there" = "$bytes $first " ] || stop "the image on voyage is not the $bytes bytes read"
second=$(dd if="$raw" bs=4m 2>/dev/null | shasum -a 256 | cut -d' ' -f1)
echo "read 2 (on pinkerton): $second"
[ "$first" = "$second" ] || stop "the stick read differently twice"
ssh -o BatchMode=yes voyage.tdf.sh "echo '$first  $name.img' > $dest/$name.sha256 && chmod 400 $dest/$name.img $dest/$name.sha256"
echo "OK: voyage:$dest/$name.img sha256 $first, read twice, kept read-only"
