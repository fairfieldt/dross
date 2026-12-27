# lwext4

Upstream: https://github.com/gkostka/lwext4

Pinned revision: `58bcf89a121b72d4fb66334f1693d3b30e4cb9c5`.
The `vendor/lwext4` source and include directories, README and LICENSE come from
that revision. Local changes are recorded in `patches/`:

- `0001-preserve-journal-generation.patch` preserves the next journal transaction
  generation across clean unmounts, preventing stale records from being accepted
  during recovery in a later mount session.
- `0002-metadata-checksum-seed.patch` uses the stored metadata CRC32C seed when
  `metadata_csum_seed` is set. Superblock and journal checksum rules are unchanged.
- `0003-zero-hole-reads.patch` returns zeroes for sparse and unwritten extents at
  every read alignment, instead of reading the physical-block-zero hole sentinel.
- `0004-latch-metadata-checksum-errors.patch` reports detected metadata checksum
  failures to the adapter independently of debug logging. The adapter latches EIO,
  suppresses subsequent writes and rejects successful service replies.
- `0005-initialize-indexed-directory-leaf.patch` initializes the empty directory
  leaf before checksumming it. Upstream computed the checksum before clearing a
  potentially nonzero inode field in reused buffer memory.
- `0006-journal-final-superblock-state.patch` journals the final summary counters
  and orphan head with every transaction. This prevents last-close inode
  reclamation from committing a bitmap/group update with an older superblock
  count. Transaction-stop failures latch through a local port callback.
- `0007-compatible-mount-and-superblock-replay.patch` marks writable mounts
  unclean without inventing EXT4_ERROR_FS (which stops Linux trusting the orphan
  chain), and updates the in-memory superblock on replay for 1 KiB blocks too.
- `0008-classify-writes-and-read-groups-without-init.patch` says what each device
  write is for and reports freed blocks, so that the adapter can order writes;
  checkpoints a block someone holds from its committed journal copy, since it may be
  changing in place; and recounts free space at mount from the group descriptors,
  where initializing every group wrote about 4,000 blocks per GiB of a fresh image.
- `0009-sparse-file-fixes.patch` fixes upstream bugs with holes, none needing a crash:
  a block joined to the front of an extent left its physical start and its index behind, shifting
  every block of it into other files' blocks; truncating into a hole freed nothing, or
  lengthened the extent before it; and a partial write to a hole left the rest of the
  new block as whatever the disk last held. It also resets the journal before clearing
  needs_recovery, so a crash between them leaves no records with the flag clear.
- `0010-journal-checksum-byte-order.patch` writes the commit checksum and hashes the
  sequence number big-endian, as JBD2 specifies. Linux turns on checksummed journals at
  mount, and refused to replay what lwext4 wrote to one, leaving a crash half applied.
- `0011-clear-recovery-flag-after-the-journal.patch` resets the journal before clearing
  needs_recovery at unmount, for the same reason as in recovery.
- `0012-read-errors-and-full-disk.patch` marks reads of a file's own bytes, so the port can
  tell a failed one from a failed read of metadata; makes `ext4_fwrite` return the error it
  met, where it returned the result of releasing the inode, so a full disk wrote 0 bytes with
  no error; and keeps the allocator's goal on the disk. After a file took the disk's last
  block, the next goal was in a group that doesn't exist, whose zeroed descriptor failed its
  checksum and latched the mount.
- `0013-tell-the-port-what-is-journaled.patch` tells the port which blocks go into the journal,
  so that it holds back file data for them until a checkpoint.
- `0014-replayed-inode-block-before-the-journal-forgets.patch` writes the block holding the
  journal's own inode before recovery resets the journal. It was still held, so it reached the
  disk after the reset, and a crash in between lost the first inode table block's changes.
- `0015-crc32c-instruction.patch` uses SSE4.2's `crc32` where the CPU has it. Checksums took more
  of a compile's writes and mapped-file reads than anything else in this server.
- `0016-checksum-index-block-after-removal.patch` sets the checksum of an index block whose entries changed when removing
  extents, in a tree with two levels of index. Upstream released it without one, so the block's next read failed its
  checksum, and a truncation in one step left it so on the disk.
- `0017-crc32c-by-words.patch` computes CRC32C eight bytes at a time where there's no instruction: 4 KiB takes 18.3 us
  instead of 38 us on the U74, which spends a third of a large file's write on these (results/rv64-nvme-20261106/fsd-analysis/batch2).
- `0018-verify-a-cached-bitmap-once.patch` checks a cached block bitmap's checksum once, as Linux does, instead of on every
  allocation. Whatever fills the buffer again clears the mark: `tests/verified-test.c`.
- `0019-allocate-a-run-in-one-bitmap-update.patch` takes the rest of a write's blocks in one allocation, with one bitmap checksum, as Linux's
  `ext4_mb_mark_context` does, and inserts one extent. It chooses the same blocks: compare `results/rv64-nvme-20261106/bitmap-runs/same-disk.txt`.
- `0020-zero-new-cache-buffers.patch` zeroes a cache buffer when it's allocated. Journal descriptors and commits and new extent tree
  blocks are filled only in part, so the rest went to the disk as whatever the memory held: `tests/run-adapter.sh` checks with poison.
- `0021-checksum-renamed-directory-parent.patch` updates a linear directory's checksum after moving its `..` entry to a new parent.
  Without it, the next lookup detects a checksum failure and the mount stops accepting operations. Indexed directories already
  refreshed their checksum. `tests/test-directory-rename.py` checks populated moves and independent e2fsck for both forms.
- `0022-mkfs-no-checksum-seed-without-checksums.patch` stops mkfs storing a metadata checksum seed on a filesystem
  it makes without metadata checksums; e2fsck otherwise asks to clear it. fsd's `oscar_format` uses this mkfs for a
  new dross partition; `tests/run-adapter.sh` checks the result with e2fsck.
- `0023-mkfs-partial-last-group-free-count.patch` gives a partial last block group the free count of the blocks it
  has. Upstream counted it as a whole group, so any disk that ends inside a group (a phone's userdata, 8.5 groups,
  100 MiB) got "Free blocks count wrong" from e2fsck; lwext4's own lazy bitmap already marked the missing blocks
  used. `tests/run-adapter.sh` formats a disk ending in a partial group and checks it with e2fsck.
- `0024-mkfs-lazy-group-init.patch` keeps `uninit_bg` (GDT_CSUM) and initializes only the first and last block
  groups at mkfs; the others keep BLOCK_UNINIT and INODE_UNINIT without ITABLE_ZEROED, with `itable_unused` at the
  whole group and a valid descriptor checksum, and lwext4's existing `get_block_group_ref` builds their bitmaps and
  zeroes their inode table when each is first used. Formatting a phone's 229 GiB userdata wrote 3.7 GiB in 243 s on
  the host before and 150 MiB in 2.7 s after (results/phone-storage/format-sizes-2). `tests/run-adapter.sh` formats
  over random bytes, fills past one group's inodes and blocks, and checks it with e2fsck.
- `0025-mkfs-descriptor-copies-and-bitmaps-only-where-needed.patch` writes the group descriptor table's copies only
  into groups that hold a superblock backup (sparse_super; elsewhere those blocks are free space, and upstream filled
  them with copies nobody reads), and zeroes bitmap blocks only for the groups mkfs initializes. With the adapter no
  longer flushing after each write while formatting, the 6T's 229 GiB userdata formats in 1822 writes and 2 flushes
  instead of 32785 writes each followed by a flush (18.2 s on the phone).
- `0026-port-zeroes-new-inode-table.patch` lets the adapter zero a group's inode table when the group is first used
  (`ext4_port_zero_blocks`): straight on the disk from its run buffer, flushed before the transaction that marks the
  table zeroed can commit, and in any cached copy. Through the journal, 8192 inodes' table (2 MiB) went into one
  transaction twice, as journal blocks and then home, and the 32-bit queue of 8 MiB, with what it already held,
  overflowed: `lazy-fill` failed with EIO at 8 MiB and at 2 MiB, and passes at both now. The table is written once
  rather than twice. The journaled path stays for when the adapter can't (no queue, a read-only overlay,
  formatting).
- `0027-port-sizes-the-block-cache.patch` asks the adapter how many blocks a mount's cache keeps
  (`ext4_port_cache_blocks`) rather than always CONFIG_BLOCK_DEV_CACHE_SIZE, which stays the most: fsd gives a 64th of
  the machine's memory.

- `0028-crc32c-big-endian.patch` assembles the eight-byte word for CRC32C from bytes rather than
  relying on little-endian memory order, so metadata and journal checksums are correct on the
  big-endian 68040 (`CONFIG_BIG_ENDIAN` in the m68k C build).
- `0029-big-endian-checksum-type.patch` compares the superblock's one-byte checksum type with its
  value rather than a little-endian-swapped 32-bit constant, so a big-endian mount accepts a
  checksummed filesystem.
- `0030-big-endian-dir-entry-inode.patch` reads a directory entry's inode number through
  `ext4_dir_en_get_inode`, which converts the on-disk little-endian field; the directory walk used the
  raw field and on a big-endian host asked for an inode of 0x0d000000 instead of 13.
The adapter, build script and freestanding libc subset are local. The adapter
includes `ext4.c` directly to extend its private namespace/journal helpers with
open-inode capabilities, classic orphan-chain cleanup and atomic replacement
rename. It is not compiled a second time. No runtime source download is needed.
The stored-seed layout follows the Linux ext4 superblock specification:
https://www.kernel.org/doc/html/latest/filesystems/ext4/super.html

The library contains mixed licenses. In this revision `src/ext4_extent.c` and
`src/ext4_xattr.c` state GPL version 2 or any later version. Other source/header
notices include BSD-style terms; retain each file's notice. Upstream's README
also explains that including its GPL files makes the complete library GPLv2.
This build includes the extent and xattr files. The combined fsd executable is
therefore distributed under GPL-2.0-or-later, with the complete corresponding
source in this repository. This does not change other Oscar components' licenses.
The upstream GPLv2 text is also staged at `/usr/share/licenses/lwext4/LICENSE`.
