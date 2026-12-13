#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
sbin=/opt/homebrew/opt/e2fsprogs/sbin
[ -d "$sbin" ] || sbin=/usr/sbin
d=../../target/fsd-adapter
mkdir -p "$d"
mkfs=${MKFS_EXT4:-$sbin/mkfs.ext4}
fsck=${E2FSCK:-$sbin/e2fsck}
sources=$(find vendor/lwext4/src -name '*.c' ! -name ext4_mbr.c ! -name ext4.c)
cc -O2 -std=gnu11 -DCONFIG_USE_DEFAULT_CFG=1 -DCONFIG_HAVE_OWN_ERRNO=1 -DCONFIG_DEBUG_PRINTF=0 -DCONFIG_DEBUG_ASSERT=0 -DCONFIG_BLOCK_DEV_CACHE_SIZE=8192 -DCONFIG_MAX_TRUNCATE_SIZE=1048576 -Ivendor/lwext4/include $sources c/adapter.c tests/adapter-test.c -o "$d/adapter-test"
"$mkfs" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/base.img" 64M
cp "$d/base.img" "$d/sleep.img"
"$d/adapter-test" "$d/sleep.img" sleep-barrier
"$fsck" -fn "$d/sleep.img" >/dev/null
rm -f "$d/sleep.img"
cp "$d/base.img" "$d/open-inode.img"
"$d/adapter-test" "$d/open-inode.img" open-inode
"$fsck" -fn "$d/open-inode.img" >/dev/null || { echo "open-inode: e2fsck"; exit 1; }
rm -f "$d/open-inode.img"
# Formatting a new dross partition: lwext4's mkfs over stale bytes, as the space freed from an APFS container
# holds, must give a filesystem e2fsck accepts and fsd can use; existing ext4 and APFS are refused.
head -c 268435456 /dev/urandom > "$d/format.img"
"$d/adapter-test" "$d/format.img" format
E2FSCK="$fsck" python3 tests/check-recovery.py "$d/format.img"
"$sbin/dumpe2fs" -h "$d/format.img" 2>/dev/null | grep -q '^Filesystem volume name: *dross-data$' || { echo "format: label"; exit 1; }
"$sbin/dumpe2fs" -h "$d/format.img" 2>/dev/null | grep -q '^Filesystem UUID: *5427c868-97ce-40d8-8ada-0cab94b35736$' || { echo "format: UUID"; exit 1; }
"$sbin/debugfs" -R "cat /home/note" "$d/format.img" 2>/dev/null | grep -q 'formatted by fsd' || { echo "format: file"; exit 1; }
"$d/adapter-test" "$d/format.img" format-refuse
"$d/adapter-test" "$d/format.img" format-replace
"$fsck" -fn "$d/format.img" >/dev/null || { echo "format-replace: e2fsck"; exit 1; }
"$sbin/dumpe2fs" -h "$d/format.img" 2>/dev/null | grep -q '^Filesystem UUID: *1fe568c6-a67c-41f2-b572-c20e9a12f582$' || { echo "format-replace: UUID"; exit 1; }
# A disk that ends inside a block group (here 8.5 groups of 128 MiB, as a phone's userdata does): the last group's
# free count must be its own blocks', or e2fsck finds "Free blocks count wrong" (fixed in ext4_mkfs.c, PROVENANCE.md).
truncate -s 1140850688 "$d/partial.img"
"$d/adapter-test" "$d/partial.img" format
"$fsck" -fn "$d/partial.img" >/dev/null || { echo "format: partial last group"; exit 1; }
rm -f "$d/partial.img"
# Groups other than the first and last are left uninitialized by mkfs (uninit_bg) and set up when first used, over
# inode tables that still hold whatever the disk had: more files than a group has inodes and files larger than a group.
head -c 1073741824 /dev/urandom > "$d/lazy.img"
"$d/adapter-test" "$d/lazy.img" format
"$d/adapter-test" "$d/lazy.img" lazy-fill
"$fsck" -fn "$d/lazy.img" >/dev/null || { echo "format: lazily initialized groups"; exit 1; }
"$sbin/dumpe2fs" -h "$d/lazy.img" 2>/dev/null | grep -q '^Filesystem features:.*uninit_bg' || { echo "format: uninit_bg"; exit 1; }
# Again with the 2 MiB queue of a 112 MB machine (fsd_queue_bytes), which a group's 2 MiB inode table would fill if it
# went through the journal: the table goes around the queue (ext4_port_zero_blocks). It failed with EIO at 8 MiB too.
# QUEUE_BYTES=2097152 runs the whole suite so.
head -c 1073741824 /dev/urandom > "$d/lazy.img"
"$d/adapter-test" "$d/lazy.img" format
QUEUE_BYTES=2097152 "$d/adapter-test" "$d/lazy.img" lazy-fill
"$fsck" -fn "$d/lazy.img" >/dev/null || { echo "format: lazily initialized groups, 2 MiB queue"; exit 1; }
rm -f "$d/lazy.img"
head -c 67108864 /dev/zero > "$d/apfs.img"
printf NXSB | dd of="$d/apfs.img" bs=1 seek=32 conv=notrunc 2>/dev/null
"$d/adapter-test" "$d/apfs.img" format-refuse
# Read-only mounts replay a journal that needs recovery into memory and leave the disk as it was: on this profile
# and on mkfs.ext4's defaults (orphan_file, metadata_csum_seed), which the external M2 data disk has.
"$mkfs" -q -F -b 4096 "$d/defaults.img" 64M
for image in base defaults; do
    cp "$d/$image.img" "$d/journal.img"
    status=0
    "$d/adapter-test" "$d/journal.img" journal-crash || status=$?
    [ "$status" = 77 ]
    "$sbin/dumpe2fs" -h "$d/journal.img" 2>/dev/null | grep -q needs_recovery || { echo "journal-crash: nothing to recover"; exit 1; }
    before=$(cksum < "$d/journal.img")
    "$d/adapter-test" "$d/journal.img" replay-readonly
    [ "$before" = "$(cksum < "$d/journal.img")" ] || { echo "read-only replay wrote the disk"; exit 1; }
    cp "$d/journal.img" "$d/journal-e2fsck.img"
    E2FSCK="$fsck" python3 tests/check-recovery.py "$d/journal-e2fsck.img"
    "$sbin/debugfs" -R "cat /journaled" "$d/journal-e2fsck.img" 2>/dev/null | grep -q 'replayed from the journal' || { echo "e2fsck replay differs"; exit 1; }
done
# A stop mid-session leaves orphans (files deleted while open) and an unclean state: a read-only mount must still read
# the disk, as Linux does, and change nothing. On mkfs.ext4's defaults (orphan_file), as the M2 data disk has.
cp "$d/defaults.img" "$d/orphans.img"
status=0
"$d/adapter-test" "$d/orphans.img" orphan-sync-crash || status=$?
[ "$status" = 77 ]
"$sbin/dumpe2fs" -h "$d/orphans.img" 2>/dev/null | grep -q -E 'First orphan inode|orphan_present|needs_recovery' || { echo "orphans: nothing pending"; exit 1; }
before=$(cksum < "$d/orphans.img")
"$d/adapter-test" "$d/orphans.img" readonly-orphans
[ "$before" = "$(cksum < "$d/orphans.img")" ] || { echo "read-only mount with orphans wrote the disk"; exit 1; }
# A clean journal but a state never marked clean (the stop came after a checkpoint): read-only still mounts.
cp "$d/defaults.img" "$d/unclean.img"
"$sbin/debugfs" -w -R "ssv state 0" "$d/unclean.img" >/dev/null 2>&1
"$sbin/dumpe2fs" -h "$d/unclean.img" 2>/dev/null | grep -q '^Filesystem state: *not clean' || { echo "unclean: state not set"; exit 1; }
before=$(cksum < "$d/unclean.img")
"$d/adapter-test" "$d/unclean.img" readonly
[ "$before" = "$(cksum < "$d/unclean.img")" ] || { echo "read-only mount of an unclean disk wrote it"; exit 1; }
cp "$d/base.img" "$d/rename-base.img"
"$d/adapter-test" "$d/rename-base.img" rename-prepare
for cut in 0 1 2 3 4 8 12 20 40 80; do
    cp "$d/rename-base.img" "$d/rename.img"
    status=0
    "$d/adapter-test" "$d/rename.img" rename-cut "$cut" || status=$?
    [ "$status" = 77 ]
    cp "$d/rename.img" "$d/independent-replay.img"
    E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img"
    "$d/adapter-test" "$d/rename.img" rename-verify
    "$fsck" -fn "$d/rename.img"
done
# Holes: lwext4 misplaced data when a hole filled just before its neighbour, and truncating into a hole freed nothing.
for seed in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    "$mkfs" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/sparse.img" 64M
    "$d/adapter-test" "$d/sparse.img" sparse "$seed"
    "$fsck" -fn "$d/sparse.img" > "$d/sparse.log" 2>&1 || { cat "$d/sparse.log"; echo "sparse seed $seed: e2fsck"; exit 1; }
done
echo "sparse files: 20 seeds match their model, e2fsck clean"
# Index blocks: cutting a file with two levels of index left the old checksum on one, which the disk then got.
cp "$d/base.img" "$d/deep.img"
"$d/adapter-test" "$d/deep.img" deep-write
"$sbin/debugfs" -R "dump_extents /cut" "$d/deep.img" 2>/dev/null | grep -q '^ *0/ *2 ' || { echo "deep: not two levels of index"; exit 1; }
"$d/adapter-test" "$d/deep.img" deep-cut
"$fsck" -fn "$d/deep.img"
"$d/adapter-test" "$d/deep.img" deep-verify
"$fsck" -fn "$d/deep.img"
cp "$d/base.img" "$d/huge.img"
"$d/adapter-test" "$d/huge.img" huge
"$fsck" -fn "$d/huge.img"
cp "$d/base.img" "$d/posix.img"
"$d/adapter-test" "$d/posix.img" posix
"$fsck" -fn "$d/posix.img"
cp "$d/base.img" "$d/orphan.img"
status=0
"$d/adapter-test" "$d/orphan.img" orphancrash || status=$?
[ "$status" = 77 ]
cp "$d/orphan.img" "$d/independent-replay.img"
E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img"
"$d/adapter-test" "$d/orphan.img" recover
"$fsck" -fn "$d/orphan.img"
# Commits in flight: requests served while one waits for its flush, then cut at writes through the run.
# A file replaced again and again: no commit is forced.
cp "$d/base.img" "$d/reuse.img"
"$d/adapter-test" "$d/reuse.img" reuse
"$fsck" -fn "$d/reuse.img"
cp "$d/base.img" "$d/flight.img"
"$d/adapter-test" "$d/flight.img" flight
"$fsck" -fn "$d/flight.img"
"$d/adapter-test" "$d/flight.img" flight-verify
"$fsck" -fn "$d/flight.img"
for cut in 1 5 10 20 40 80 120 160 200 230; do
    cp "$d/base.img" "$d/flight-cut.img"
    status=0
    "$d/adapter-test" "$d/flight-cut.img" flight-cut "$cut" || status=$?
    [ "$status" = 77 ] || [ "$status" = 78 ]
    cp "$d/flight-cut.img" "$d/independent-replay.img"
    E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img" > /dev/null
    "$d/adapter-test" "$d/flight-cut.img" recover
    "$fsck" -fn "$d/flight-cut.img" > /dev/null
done
echo "flight: served during flushes, read back, and every cut replays clean"
cp "$d/base.img" "$d/rw.img"
"$d/adapter-test" "$d/rw.img" write
"$d/adapter-test" "$d/rw.img" verify
"$fsck" -fn "$d/rw.img"
"$d/adapter-test" "$d/rw.img" readonly
cp "$d/base.img" "$d/remount.img"
"$d/adapter-test" "$d/remount.img" remount
"$fsck" -fn "$d/remount.img"
cp "$d/base.img" "$d/error.img"
"$d/adapter-test" "$d/error.img" ioerror
cp "$d/base.img" "$d/flusherror.img"
"$d/adapter-test" "$d/flusherror.img" flusherror
for cut in 0 3 12 40; do
    cp "$d/base.img" "$d/crash.img"
    status=0
    "$d/adapter-test" "$d/crash.img" crash "$cut" || status=$?
    [ "$status" = 77 ]
    cp "$d/crash.img" "$d/independent-replay.img"
    E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img"
    "$d/adapter-test" "$d/crash.img" recover
    "$fsck" -fn "$d/crash.img"
done

cp "$d/base.img" "$d/unsupported.img"
python3 - "$d/unsupported.img" <<'PYCODE'
import struct,sys
with open(sys.argv[1], 'r+b') as f:
    f.seek(1024+92)
    flags=struct.unpack('<I',f.read(4))[0]
    f.seek(1024+92)
    f.write(struct.pack('<I',flags|0x1000))
PYCODE
"$d/adapter-test" "$d/unsupported.img" reject
cp "$d/base.img" "$d/large.img"
debugfs=${DEBUGFS:-$sbin/debugfs}
"$debugfs" -w -R 'write /dev/null /large' "$d/large.img" >/dev/null 2>&1
"$debugfs" -w -R 'set_inode_field /large size 5368709243' "$d/large.img" >/dev/null 2>&1
"$d/adapter-test" "$d/large.img" large
"$fsck" -fn "$d/large.img"

# The metadata seed must survive a UUID change. Indexed directories and an
# external extent tree exercise more than the superblock/inode paths.
mkdir -p "$d/seed-source/many"
python3 - "$d" <<'PYSEED'
from pathlib import Path
import sys
p=Path(sys.argv[1])
for i in range(300):(p/'seed-source/many'/f'file-{i}').write_bytes(b'seed fixture')
(p/'seed-source/extents').touch()
(p/'seed-debugfs.cmd').write_text(''.join(f'fallocate /extents {i*2} {i*2}\n' for i in range(20))+'set_inode_field /extents size 163840\n')
PYSEED
"$mkfs" -q -F -b 4096 -O orphan_file,metadata_csum_seed -d "$d/seed-source" "$d/seed.img" 64M
"$debugfs" -w -f "$d/seed-debugfs.cmd" "$d/seed.img" >/dev/null 2>&1
"$fsck" -fyD "$d/seed.img"
tune2fs=${TUNE2FS:-$sbin/tune2fs}
"$tune2fs" -U random "$d/seed.img"
cc -O2 -std=gnu11 -DCONFIG_USE_DEFAULT_CFG=1 -DCONFIG_HAVE_OWN_ERRNO=1 -DCONFIG_DEBUG_PRINTF=1 -DCONFIG_DEBUG_ASSERT=0 -DCONFIG_BLOCK_DEV_CACHE_SIZE=8192 -DCONFIG_MAX_TRUNCATE_SIZE=1048576 -Ivendor/lwext4/include $sources c/adapter.c tests/adapter-test.c -o "$d/adapter-seed-test"
python3 - "$d" <<'PYCHECK'
from pathlib import Path
import subprocess,hashlib,sys
p=Path(sys.argv[1]);image=p/'seed.img';before=hashlib.sha256(image.read_bytes()).digest()
r=subprocess.run([str(p/'adapter-seed-test'),str(image),'seed'],text=True,capture_output=True)
(p/'seed-checksums.log').write_text(r.stdout+r.stderr)
assert r.returncode==0,r.stderr
assert 'checksum failed' not in r.stdout.lower(), 'see seed-checksums.log'
assert before==hashlib.sha256(image.read_bytes()).digest(), 'read-only mount wrote image'
print('stored seed: indexed directory, external unwritten extents, no checksum warnings, image unchanged')
PYCHECK
"$fsck" -fn "$d/seed.img"
# A journal's replay is Linux's or fsd's, but orphan-file entries are only Linux's: pending ones must be refused.
cp "$d/seed.img" "$d/orphan-present.img"
python3 - "$d/orphan-present.img" <<'PYORPHAN'
import struct,sys
def crc32c(data):
    c=0xffffffff
    for b in data:
        c^=b
        for _ in range(8):c=(c>>1)^(0x82f63b78 if c&1 else 0)
    return c
with open(sys.argv[1],'r+b') as f:
    f.seek(1024);s=bytearray(f.read(1024))
    flags=struct.unpack_from('<I',s,100)[0]
    struct.pack_into('<I',s,100,flags|0x10000)
    struct.pack_into('<I',s,1020,crc32c(bytes(s[:1020])))
    f.seek(1024);f.write(s)
PYORPHAN
"$d/adapter-test" "$d/orphan-present.img" reject

python3 - "$d" <<'PYCORRUPT'
from pathlib import Path
import struct,sys,hashlib,subprocess
p=Path(sys.argv[1]);data=bytearray((p/'seed.img').read_bytes())
def crc32c(data):
    crc=0xffffffff
    for b in data:
        crc ^= b
        for _ in range(8):crc=(crc>>1)^(0x82f63b78 if crc&1 else 0)
    return crc
assert crc32c(data[1024:1024+1020])==struct.unpack_from('<I',data,1024+1020)[0]
seed=struct.unpack_from('<I',data,1024+0x270)[0]
struct.pack_into('<I',data,1024+0x270,seed^0x12345678)
struct.pack_into('<I',data,1024+1020,crc32c(data[1024:1024+1020]))
image=p/'seed-corrupt.img';image.write_bytes(data);before=hashlib.sha256(data).digest()
subprocess.run([str(p/'adapter-test'),str(image),'integrity'],check=True)
assert before==hashlib.sha256(image.read_bytes()).digest(), 'corrupted read-only image was written'
PYCORRUPT

# Runs of blocks, on each block size: what they leave must satisfy e2fsck, which checks every count and bitmap.
for block in 1024 2048 4096; do
    "$mkfs" -q -F -b "$block" -O ^orphan_file,^metadata_csum_seed "$d/runs.img" 64M
    "$d/adapter-test" "$d/runs.img" runs "$block"
    "$fsck" -fn "$d/runs.img" > "$d/runs.log" 2>&1 || { cat "$d/runs.log"; echo "runs at $block: e2fsck"; exit 1; }
done
"$mkfs" -q -F -b 1024 -O ^orphan_file,^metadata_csum_seed "$d/runs.img" 16M
"$d/adapter-test" "$d/runs.img" run-insert
"$fsck" -fn "$d/runs.img" > "$d/runs.log" 2>&1 || { cat "$d/runs.log"; echo "run-insert: e2fsck"; exit 1; }
# With bounds checked, where the compiler offers it: a run must stop at the end of its group's bitmap.
if cc -fsanitize=address -O1 -g -std=gnu11 -DCONFIG_USE_DEFAULT_CFG=1 -DCONFIG_HAVE_OWN_ERRNO=1 -DCONFIG_DEBUG_PRINTF=0 -DCONFIG_DEBUG_ASSERT=0 -DCONFIG_BLOCK_DEV_CACHE_SIZE=8192 -DCONFIG_MAX_TRUNCATE_SIZE=1048576 -Ivendor/lwext4/include $sources c/adapter.c tests/adapter-test.c -o "$d/adapter-asan" 2>/dev/null; then
    "$mkfs" -q -F -b 1024 -O ^orphan_file,^metadata_csum_seed "$d/runs.img" 64M
    ASAN_OPTIONS=detect_leaks=0 "$d/adapter-asan" "$d/runs.img" runs 1024
    "$mkfs" -q -F -b 1024 -O ^orphan_file,^metadata_csum_seed "$d/runs.img" 64M
    ASAN_OPTIONS=detect_leaks=0 "$d/adapter-asan" "$d/runs.img" run-group-end
    "$fsck" -fn "$d/runs.img" > "$d/runs.log" 2>&1 || { cat "$d/runs.log"; echo "run-group-end: e2fsck"; exit 1; }
fi
"$mkfs" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/runs.img" 256M
"$d/adapter-test" "$d/runs.img" runs-long
"$fsck" -fn "$d/runs.img" > "$d/runs.log" 2>&1 || { cat "$d/runs.log"; echo "runs-long: e2fsck"; exit 1; }

# A block bitmap is checked once per cached copy: never past the bytes it checked, and always on first use.
cc -O2 -std=gnu11 -DCONFIG_USE_DEFAULT_CFG=1 -DCONFIG_HAVE_OWN_ERRNO=1 -DCONFIG_DEBUG_PRINTF=0 -DCONFIG_DEBUG_ASSERT=0 -DCONFIG_BLOCK_DEV_CACHE_SIZE=8192 -Ivendor/lwext4/include vendor/lwext4/src/ext4_blockdev.c vendor/lwext4/src/ext4_bcache.c tests/verified-test.c -o "$d/verified-test"
"$d/verified-test"
"$mkfs" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/bitmap-corrupt.img" 64M
python3 - "$d/bitmap-corrupt.img" <<'PYBITMAP'
import struct, sys
data = bytearray(open(sys.argv[1], 'rb').read())
assert struct.unpack_from('<H', data, 1024 + 56)[0] == 0xef53
bitmap = struct.unpack_from('<I', data, 4096)[0]
data[bitmap * 4096 + 3000] ^= 0x80
open(sys.argv[1], 'wb').write(data)
PYBITMAP
"$d/adapter-test" "$d/bitmap-corrupt.img" bitmap-corrupt
"$mkfs" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/after-replay.img" 64M
status=0
"$d/adapter-test" "$d/after-replay.img" crash 8 || status=$?
[ "$status" = 77 ]
"$d/adapter-test" "$d/after-replay.img" recover-write
"$fsck" -fn "$d/after-replay.img"

# A buffer that isn't filled whole must not take memory's old contents to the disk: allocate with poison, then look for it.
"$mkfs" -q -F -b 4096 -O ^orphan_file,^metadata_csum_seed "$d/poison.img" 64M
MallocPreScribble=1 MallocScribble=1 MALLOC_PERTURB_=85 "$d/adapter-test" "$d/poison.img" poison
python3 - "$d/poison.img" <<'PYPOISON'
import re, sys
data = open(sys.argv[1], 'rb').read()
hits = sorted({m.start() // 4096 for m in re.finditer(rb'\xaa{16}', data)})
assert not hits, f'allocator poison on the disk, in {len(hits)} blocks, first {hits[:8]}'
print('no allocator poison on the disk')
PYPOISON

# Last-close reclamation must survive a crash without clean unmount, and a
# later writable service mount must not be allowed to repair the test first.
for block in 1024 2048 4096; do
    "$mkfs" -q -F -b "$block" -O ^orphan_file,^metadata_csum_seed "$d/reap-$block.img" 64M
    for round in 1 2 3 4; do
        for phase in reap-crash verify-crash; do
            status=0
            "$d/adapter-test" "$d/reap-$block.img" "$phase" || status=$?
            [ "$status" = 77 ]
            cp "$d/reap-$block.img" "$d/independent-replay.img"
            E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img"
        done
    done
    for cut in 0 1 2 3 4 8 12 20 40 80; do
        cp "$d/reap-$block.img" "$d/reap-cut.img"
        status=0
        "$d/adapter-test" "$d/reap-cut.img" reap-cut "$cut" || status=$?
        [ "$status" = 77 ]
        E2FSCK="$fsck" python3 tests/check-recovery.py "$d/reap-cut.img"
    done
    "$mkfs" -q -F -b "$block" -O ^orphan_file,^metadata_csum_seed "$d/orphan-$block.img" 64M
    status=0
    "$d/adapter-test" "$d/orphan-$block.img" orphancrash || status=$?
    [ "$status" = 77 ]
    cp "$d/orphan-$block.img" "$d/independent-replay.img"
    E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img"
    status=0
    "$d/adapter-test" "$d/orphan-$block.img" verify-crash || status=$?
    [ "$status" = 77 ]
    cp "$d/orphan-$block.img" "$d/independent-replay.img"
    E2FSCK="$fsck" python3 tests/check-recovery.py "$d/independent-replay.img"
    echo "last-close crash/restart summaries and native/Linux orphan recovery: $block-byte blocks passed"
done
