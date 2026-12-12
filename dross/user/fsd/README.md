# ext4 service

fsd runs lwext4 in a userspace process. It owns one explicitly supplied block
channel and serves one mount channel. The kernel contains no ext4 implementation.
Sources and license details are in [PROVENANCE.md](PROVENANCE.md).

A mount is read-only unless its bootstrap includes `%writable=1`:

```
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
```

The first Linux-filesystem GPT partition is selected, or `%partition=N` selects a
partition by number. Without GPT, the whole device is used, unless `%partition=N`
names one of the four primary entries of the disk's MBR (a PC's disk, as
`i586/disk.py` makes for the 32-bit x86 VM, whose data volume is entry 2). The
partition must be within the device and aligned to its physical blocks. Only the given block
capability grants device access; fsd receives no PCI or system resource.

## Filesystem profile

Supported filesystem blocks are 1, 2 and 4 KiB; device blocks are power-of-two
sizes from 512 through 4096 bytes. The recommended image profile is:

```
mkfs.ext4 -b 4096 IMAGE
```

Do this only on a newly created disposable image or a volume you intend to format.
`linux/mkroot.py` makes a root image in this profile.
The adapter rejects unknown compatible, incompatible and read-only-compatible
feature bits. It also rejects multi-mount protection, external journals, encryption,
inline data, bigalloc and other features outside lwext4's supported masks.
Both kinds of mount accept `metadata_csum_seed` and `orphan_file`, which `mkfs.ext4` enables by
default. Stored checksum seeds are used for filesystem metadata; changing the UUID does not change
that seed. A writable mount uses the classic orphan chain rather than the orphan file, and refuses a
filesystem with entries pending in the orphan file. Writable mounts require an internal journal.
A read-only mount of a filesystem whose journal needs recovery replays the journal
into memory, as Linux does for a read-only mount, and serves the recovered filesystem
without writing the disk; the replay may hold at most 64 MiB, and a larger one is
refused with `EROFS`. A writable mount recovers the journal on the disk before serving
requests. fsd logs the superblock's state and feature flags before every mount.

`oscar_format` makes a new journaled ext4 filesystem with lwext4's own mkfs, which
writes every metadata block itself, so stale data in a new partition is never read as
metadata. Block groups other than the first and last are left uninitialized (`uninit_bg`):
their bitmaps are built and their inode table zeroed when each is first used, so formatting
takes seconds even on hundreds of GiB. It refuses a device that already holds ext4, APFS or HFS+.
There is no fallback that writes an unsupported volume.

The lwext4 block cache has up to 8192 entries, at most 32 MiB of block data (a 64th of the machine's memory where
that is less: from 2 GiB up, all of them), in memory of
its own; a second scan of 20,000 files needs no device reads, against 1,371 with 32
entries (results/dross/rwfs-20261103/tuning). Its allocation failures return errors
through the adapter. Other library
metadata and journal allocations use fsd's existing bounded process heap.

All of fsd's memory is pinned once taken, and a 32-bit machine has at most 512 MiB, the first of them 112 MB. A
32-bit build is sized for that: at most 1024 block cache entries (4 MiB), and a 64th of the memory below that (on
every machine: 448 on the 112 MB VAIO), pinned 256 KiB at a time as the cache fills (a desktop session there used 180); the cache of what was read, below, takes its
memory 2 MiB at a time rather than 64 MiB and holds at least that much rather than at least 64 MiB; a writable
mount's queue is a 32nd of the memory, from 2 MiB to 8 MiB rather than 32 MiB (2 MiB on the VAIO), and a run of
writes ends its transaction before the transaction's
journal blocks need more than half of the quarter of the queue kept free for them; a mapped file is read 2 MiB
ahead rather than 32 MiB; shared-write regions take 8 MiB in all rather than 64 MiB; and a read-only mount
replays at most 16 MiB of journal in memory rather than 64 MiB.

File data doesn't go through that cache: lwext4 reads it straight from the device. Below lwext4, every read and write
of the disk passes through a second cache, of 1/32 of the machine's RAM up to 1 GiB, in 64 KiB chunks, taken as it is read and never given back
(`src/cache.rs`). Writes update it, and nothing else writes to the volume, so it can't go stale. A compile's libraries are
read from the disk once, and small reads along a file share one command.

## A root on an existing disk

To make `/` a disk that already holds files, from Linux with the partition mounted: extract the root's
files over it (a rootfs tar, `/bin/busybox` and its links), `mkdir -p dev proc sys tmp run root`, and
`ln -s / disk` if programs use the older `/disk` paths. Then in `init.conf`, in place of `mount`:

```
channel disk
channel rootup
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=$boot-epoch
root rootfs rootup 60000
```

and start programs by path, as `start /bin/busybox sh /etc/rc`. `linux/mkroot.py` makes a new root image
instead, which erases what's on the partition.

## Capabilities for native programs

`%programs-root=PATH` registers one more service with the broker, `programs`, reading that directory, for the launcher. A
program that has `files` can't reach it, and nothing can write through it.

A `@files=NAME` channel gives native programs a directory capability, with or without the kernel's mount. `%files-root=PATH`
is what it reaches, `/` by default; it is read-only unless the mount is writable:

```
channel disk
channel files
native usbd @disk=block
native fsd @disk=block @files=files %writable=1 %files-root=/home
native PROGRAM @files=files
```

`dross_rt::protocol::filesystem` is the client. A directory reaches only what is below it. A path is relative, with no
`..`, and fails if any part of it is a symbolic link, whether or not the link stays inside. `open_directory` gives a
capability for a directory below, which can drop writing and can't regain it, to hand to another program. A file
capability opened to read can't write. `%source-root` offers one more directory through the broker, as `source`, for a code editor; if it isn't there, `source` reaches the same as `files`. `set_permissions` sets a regular file's low nine mode bits, so that a program saving through a
temporary file can keep the execute bit. `linux/rwfs/native-files-test.py` checks all of this, and the disk from outside.

## Current operations and limits

Native file endpoints also own advisory range locks. `set_locks` atomically
replaces that open owner's complete set in either the file or volatile-index
domain. Shared locks coexist; an overlapping exclusive lock conflicts with
another owner. `Busy`, denial and admission errors preserve every prior lock.
`has_conflict` queries foreign owners without acquiring a lock. Duplicated or
transferred endpoints retain the same owner, with one RPC reader; explicit unlock
or final peer close (including process death) releases its locks. These native
advisory locks coordinate participating native clients; they do not turn raw
mount writes or Unix processes into cooperating lock owners.

A bounded kernel event queue observes final File and Directory peer departures
before each request dispatch. Watches use nonreused generation keys and are
canceled before slot reuse. This orders close-triggered orphan cleanup before a
later sync. A request without an acknowledgment remains an uncertain outcome;
queued work from a vanished final peer may be discarded during cleanup.

Ordinary sync commits durable data and journal records; it does not promise an
empty journal. Clean OS shutdown uses fsd's private `service` control (operation
19), after application owners stop. The common exit path closes remaining
descriptions, writes back mappings, checkpoints, stops the journal and unmounts.
The owner must require both the zero status reply and normal process exit before
reboot. Close/writeback/unmount failures propagate to that reply and a nonzero
exit; a timeout is not a clean-unmount proof. Native-only boots must explicitly
retain this private service/process custody, since ordinary `files` authority
does not grant filesystem shutdown.

The service bounds each set at 32 ranges and all sets at 4,096 ranges. Volatile
coordination uses one generation per pinned inode, with stable page objects up to
1 MiB each, 256 region indices, and at most 64 MiB of backing retained across live
generations. Kernel account limits also apply to exported backing retained by
clients. An ordinary read-open file receives only read-only index Memory.
`SHARED_WRITE` explicitly requests writable index authority and requires a
writable Directory, independently of data `WRITE`. A read owner can establish an
empty coordination lease for readonly WAL recovery; that grants no writable page
or exclusive index slot. The last generation owner departure discards the whole
volatile index. A later generation uses new zeroed Memory, isolated from any old
mapping a client retained. This index is not durable file data; file and directory
`sync` still perform the real storage flush.

`remove_tree` removes a subtree below a writable directory without following
symlinks. Leaf links are unlinked; the capability root and `..` are rejected.
Each call checks its deadline and is bounded to 128 directory levels and 4,096
traversal steps. Errors or limits may leave a partially removed tree. Directory
capabilities pin their granted inode and verify the root path before operations;
a renamed, removed or replaced root fails closed instead of rebinding to a new
directory. Native `std::fs::remove_dir_all` uses this service operation. Rust's
blocking `File::lock` convenience API remains unsupported; native SQLite uses
the explicit owner-scoped protocol directly.

Writable mounts support file and directory creation, reads, writes, append,
shrinking and zero-extending truncation, symlinks, hard links, atomic replacement
rename, open-unlinked regular files, empty-directory removal, mode/owner changes,
timestamps, stat and readdir.
The kernel enforces its existing Unix permission checks before requesting changes.
Timestamp updates preserve nanoseconds when the inode has ext4 extra timestamp
fields; unrepresentable timestamps return an error before either time changes.

Read/write operations on writable mounts use bounded range RPCs, so ordinary reads
do not allocate a whole-file snapshot. Read-only mounts preserve whole-file shared
snapshots for model and library access, with the separate bounded kernel cache.

## File mappings on a writable mount

mmap and exec use one memory object per inode, which fsd owns and the kernel maps. It starts with no memory behind it:
a fault asks fsd for the 1 MiB around the page and waits, and fsd reads it between other requests, reading on ahead
of a program going through the file in order. So mapping a file of any size takes no time and no memory, a large file
holds up neither the mount nor lookups, and mapping a file already mapped, or run recently, makes no request. While the
object exists, read and write go through it as well as the file, so it can't go stale and there is nothing to invalidate.

A page that can't be read ends the program that touched it, with SIGBUS, whether it faulted itself or a system call
did it for it (which returns EFAULT). What has been loaded stays until the last mapping goes: nothing evicts it, so a
file read all the way through costs its size in memory until then. Read-only mounts still read a whole file when it
is first mapped.

What a shared mapping guarantees:

- All mappings of a file, read(2) and write(2), in any process, see each other's
  changes at once. x86 keeps stores in order; there is no other ordering promise.
- After msync(MS_SYNC), fsync, fdatasync, syncfs or sync returns successfully, what
  was stored before the call is on the disk and survives power loss.
- Otherwise stores reach the file within 5 s, or at the last munmap or process exit,
  and the disk within 5 s after that. Those reaching the disk together have no order
  between them, and a crash may keep some and not others, at 64 KiB granularity or
  finer. Stores are found by a hash per 64 KiB, so a store that leaves a chunk's
  64-bit hash unchanged (about 1 in 2^64) wouldn't be written.
- A mapping can extend past the end of the file: its object grows to fit. Bytes past
  the end read as zero and aren't kept. There is no SIGBUS, unlike Linux, and after a
  shrink the mapping stays valid and reads zero.
- A private read-only mapping shares the object, so it sees later changes, as on Linux
  until a first write. A private writable mapping is a copy made when it is mapped.
  In the kernel's RAM tree (`/run`, `/dev/shm`, and `/tmp` without a writable root on disk), a shared
  writable mapping fixes the file's size at what the mapping covers: a later write past that returns ENOSPC.

A write-back hashes what has been loaded of a file mapped writable, so an fsync of one takes about a second per 5 GiB
loaded.

Each writable regular-file open description owns a separate channel capability.
Reads, writes, fstat, truncation and metadata updates use that inode identity after
rename or unlink. No caller-supplied inode number grants access. The final channel
close releases the inode; unnamed inodes remain on the journaled classic orphan
chain until then. A later writable mount reaps orphans left by an interrupted
server. Superblock counts and the orphan head join the same committed transaction
as the allocation bitmaps and group counters. Replacement rename changes both
names in one journal transaction. The
kernel serializes namespace requests with its namespace cache updates.

This is not a complete POSIX filesystem implementation. Directory open descriptions
and cwd still use namespace paths. Growing a file, by truncation or a write beyond
its end, makes a hole, so posix_fallocate promises the size but no space. Holes and
unwritten extents read as zeroes. External writers must not share the mounted volume.
Large write calls are split into bounded requests, so append serialization applies to
each request rather than an arbitrarily large user write. At most 8000 server open
descriptions are active at once, including one per mapped file: Zig alone keeps more than
1000 cache files open while it builds musl.

## Durability and errors

WRITE completion means the USB transport completed, not that data is durable.
FLUSH issues SCSI SYNCHRONIZE CACHE (10), with IMMED clear, and checks command
status and zero residue. A transport failure returns an error, and so does a
rejected flush, unless the disk also reports no write cache (MODE SENSE, asked only
after the rejection), which leaves nothing to flush. Some USB sticks do this.

A writable mount queues device writes in 32 MiB of memory, or a 32nd of the machine's memory below 1 GiB, at least
2 MiB. A commit sends part of them, with a flush after each step:

1. file data and journal blocks, so a commit block never describes what isn't stable;
2. commit blocks: if one is lost, replay stops there and ignores later transactions.

Metadata for its home location and the journal's tail stay in the queue, where reads
see them. A checkpoint sends what isn't committed yet in those two steps, and then:

3. metadata in its home location, the last version of each block;
4. the journal's tail.

When a block going home has file data queued under it (freed and taken for metadata), the
checkpoint commits that first, waiting for the commit's flushes.

So replay can see every transaction since the last checkpoint. fsync, fdatasync, syncfs
and sync commit and are answered once the flush after the commit blocks has finished: two
flushes. Otherwise a commit comes within 5 s, or
when the queue fills, so as on ext4 a crash can lose the last seconds of operations that
weren't synced, and leaves the filesystem consistent with those operations in order. A
checkpoint comes within 30 s, when half the journal is used, when the queue is full of
metadata, and at unmount. An error reported by a commit may arrive on a later call than
the write it belongs to.

fsd doesn't wait for a flush. The next stage waits for it, and so does any command to the
device, which takes one at a time; meanwhile requests that need nothing from the disk are
answered, writes join the queue for the next commit, and a read of blocks the queue holds
is answered from it. After a flush, programs reading the disk keep it while their requests
follow each other within 10 ms, for up to 250 ms, before the next stage or commit takes it.
Syncs that arrive while the disk flushes share the next commit, and a mount-wide sync
(SYNC_ON) is answered on a channel of its own, so lookups go on meanwhile.

With 2 s flushes (`linux/rwfs/stall-test.py`, results/storage-serialization-20261109): beside a
program appending and fsyncing without a pause, a small stat or open+read took at most 1.1 ms,
against up to 8 s when fsd waited; beside one that also fsyncs its directory, 0.8 ms against
4 s; beside unsynced writes, whose commits and checkpoints the timers start, one of 1676 took
1 s and the rest at most 1 ms, against up to 8 s. 64 KiB reads of a file not yet read went at
32 MiB in 2.1 s, against 832 KiB in 20 s. A read the caches can't answer still waits for the flush
in progress, and fsync still costs two flushes.

A run of writes to open files shares one transaction, whichever files they go to. Any
other operation that isn't a read ends it, as does a sync, the 5 s timer, or a transaction of
an eighth of the journal. Nothing else joins it: a call that fails can abort its
transaction, which would take the run's metadata with it.

File data can't go just anywhere. Data for a block freed since the last commit waits for
a commit, or a crash could show it in the file that held the block. Data for a block
journaled since the last checkpoint waits for a checkpoint, or replay could write old
metadata over it.

The reverse also matters: metadata for a block whose data is still queued first sends that
data with a commit, as a transaction waiting to commit may still say it is a file's.

The adapter refuses device writes independently when mounted read-only. It latches
write and flush failures, failed reads of metadata and detected metadata checksum
failures, returns EIO for those failures and refuses subsequent writes. A failed read of
a file's own data is not latched, as on Linux: that read gets EIO, a program touching a
mapped page there gets SIGBUS, and the rest of the disk goes on working. A full disk
gets ENOSPC and works again once there is room. This also
covers library paths that do not propagate every lower-level write failure.
After an I/O failure, remount and recovery are required. An error may follow a
partially completed write; recovery is not a promise of application-level atomicity.
fsd does this itself when the disk left and came back (GENERATION below, USB hotplug): it discards everything held in
memory and mounts what the disk has, replaying its journal as after a power cut. What wasn't synced is gone, open files
fail with EBADF until reopened, and paths work again. An error with the disk still present stays latched as above.
A device must truthfully implement SYNCHRONIZE CACHE for those guarantees to hold.

A planned reboot writes back mappings, checkpoints and stops the journal, marks the disk clean, and waits for the
device to confirm the flush before fsd exits. Init shares a 20 s budget across filesystems. It asks configured disk
controllers to stop once the filesystem reports confirm completion. Refusals, disconnected peers and unanswered
requests leave an incomplete drain in the shutdown log. A forced reset can then leave a disk requiring journal replay.

A filesystem served only to native clients uses an explicit participant in `init.conf`:

```
fs-shutdown data-drain
native fsd @disk=block @files=files @data-drain=shutdown %writable=1
```

Init keeps the control end and sends a monotonic deadline plus a private reply channel. Fsd reports writeback,
unmount and flush status on that reply channel. The same grant works on a supervised `service fsd` line. Init drains
a filesystem that serves a Unix mount through that instance's private admin endpoint.

### Shutdown compatibility

- The mount channel's fsd operation `UNMOUNT` (19) and signed status remain available. This keeps existing
  mixed-image mount grants and shipped fsd builds usable.
- The legacy personality registration passes zero as its third argument to `PERSONALITY_REGISTER`. Its launch
  endpoint still carries the System proof for the kernel's `SYSTEM_EXIT` prepare adapter. OS images with a
  separate Unix admin endpoint drain from userspace. Their kernel prepare call returns `NotSupported`.
- The Unix administration operation `personality::UNMOUNT` keeps its numeric slot. The zero-deadline form
  preserves the eight-byte reply for old callers, including the original rv-desktop fixture. The extended form
  carries an absolute deadline and returns both the adapter status and any filesystem status. Current prepare
  callers reject the old eight-byte reply because older unixd builds could acknowledge a failed drain.
- The storage format is unchanged. Use matched init and unixd binaries for a bound image. Older images can
  still read and recover the same supported ext4 layout.

## Restarting

The one desktop graph runs the data disk's fsd as an init `service` (DRIVER-RESTART.md): `initctl restart fsd`, or
`tools/ship.py --restart fsd` with a new build, stops it and starts it again, and init keeps the mount channel open
meanwhile, so a program touching /disk waits for the next run rather than failing.

A stop (`src/restart.rs`): fsd reads no more requests (they wait in their channels for the next run), finishes what it
has read (a large read's turns, mappings being answered, syncs; at most 8 s), writes back what programs stored in
mapped files, unmounts the disk clean and answers its last flush. It then hands init, for the next run: each Unix
program's open file (its channel, inode and open flags), each mapped file's memory with what was loaded and the
hashes of what was written back, the pager channel that memory asks on, the change-count page unixd maps, and the
disk's window (a provider sends it once) and broker connection. The next run mounts and opens each file again by its
inode (`oscar_open_inode`), so a program sees only a pause: its descriptors, its mappings and stores made in them
after the write-back all carry on. A file deleted while open can't be found by inode once its last description
closes, so the stop closes and frees it; its holder's next request gets ESTALE. Native programs' capabilities close
too; they connect again through the broker, which the new run registers with again (`Client::resumed`).

A crash, or `initctl kill fsd`, leaves no handoff. Everything the dead run held in memory is gone, as at a power cut
(Durability above): the next mount replays the journal, and what wasn't synced may be lost. The run writes RESET on
the mount channel before anything else (`i64 "fsdreset"`, `u64` its generation, `Service::generation`): unixd then
drops what it kept of the old run (cached lookups, mapped views, the change-count page, which the new run starts above
any count the old one reached) and sends BARRIER (op 22, `u64 nonce`), answered (`i64 "barrier!"`, the nonce) after
every reply owed for what was read before it. A request the dead run had read and not answered is then known to be
lost and fails with EIO; one still queued is answered. A file opened through the dead run fails with ESTALE (logd starts
again on that, and carries on after its last record). Its mapping is memory whose pager has gone: pages loaded stay,
stores in them reach no file, a page not loaded faults (SIGBUS), and msync of it fails with EIO (the kernel's
OBJECT_INFO flag bit 4), so a program learns to map the file again.

The disk itself must not take a write from the dead run after the new run starts. Through the broker (the phone's
`block/userdata`), the new run connects afresh, and a provider serves one client at a time: what the dead run sent is
done (or dropped) before the next client is taken. On init's own channel (`@disk=block`: hallow, indite, the Deck,
virtio) the dead run may have left requests queued and answers unread, and the provider sent its window once. The new
run sends RESET (`dross_rt::protocol::block`) before anything else: the provider answers what came before it, in order
(as a disk finishes writes already issued), then the RESET, and sends the window again with the next INFO. The run
drops every answer until its own RESET's and touches the window only after it. usbd (and apple-usbd), virtiod, nvmed,
sdhcid, ramdiskd and block-relay answer RESET. A provider that doesn't leaves the disk alone: every request on /disk
gets EIO until the machine restarts. A run that can't serve the disk for any other reason does the same, rather than
exit into a restart loop with programs waiting.

A provider's restart before the mount is not taken up: fsd's own reads before lwext4 mounts (the partition table,
`%check=1`'s walk, the superblock) don't ask the new run for its window, and `recover` has no superblock to compare
until lwext4 has read one, so it takes the new run for a different disk. The mount fails with ESTALE, the run exits 1,
and init starts fsd again, which mounts clean (filedisk's QEMU test with filedisk killed during the check,
2026-12-12). Taking the new run there would need GENERATION asked before the first read and the superblock recorded
from fsd's own read of it.

Native programs that hold a `files` directory from the launcher (`filesystem::Directory::from_bootstrap`) get a
`files-view` beside it, and connect again through it to the new run: a call whose request never went is sent again,
one whose answer was lost fails once. Files they opened through the run that went are gone; they open them again.

`tools/test-restart-vm.py` restarts and kills fsd in AArch64 guests while a program writes and syncs files through open
descriptors and another fills a shared mapping and msyncs it, ships a build as ship.py does, and checks every synced
file and the mapping on the disk with e2fsck and debugfs afterwards. Its `wired` case kills fsd under a writing loop
on init's channel and requires the disk back without a reboot, and a native program (files-check) holding a `files`
directory and an open file across the restart and the kill to get both back.

## Block channel

One client uses a shared 1 MiB DMA window. Requests are serialized; it must not
change the window while a command is outstanding. Integers are little-endian.

| Request | Layout | Success reply |
|---|---|---|
| INFO (0) | `u8 op` | `i64 status, u32 block_size, u64 block_count`, window handle if the client doesn't hold it yet |
| READ (1) | `u8 op, u64 lba, u32 count` | `i64 status`; blocks start at window offset zero |
| WRITE (2) | same as READ | `i64 status`; blocks come from window offset zero |
| FLUSH (3) | `u8 op` | `i64 status`; preceding writes reached stable storage |
| GENERATION (4) | `u8 op` | `i64 status, u64 count`; changes when a disk that left is back. Optional |
| RESET (5) | `u8 op, u64 nonce` | `i64 "blkreset"`, `u64 nonce`, after the answers to everything sent before it; the next INFO carries the window again |

A negative status is an errno. READ/WRITE reject empty, oversized or out-of-range
requests. INFO gives READ, WRITE, MAP and TRANSFER rights on the window.

A provider restarted as an init service (DRIVER-RESTART.md, "Clients reconnect") reports a new GENERATION. If it
handed its window over to the new run, it serves the client at once and sends no window with a later INFO. If it
couldn't, its new window is new memory: it answers READ, WRITE and FLUSH with ESTALE (-116) until the client's INFO,
which carries the new window. fsd, on a new generation after an error or on ESTALE, asks with INFO, maps what comes
(keeping its window if nothing does), drops what it read and mounts again; it never writes from a window the provider
has replaced. aarch64/test-virtio.py `provider-restart` runs both kinds of restart under a writer (user/fsd/src/bin/block-relay.rs),
and ramdiskd's own restart, which hands its disk and window over.

A provider implements this once through `dross_rt::protocol::block::Server`: it supplies a `Device` (geometry, blocks
between the window and the device, flush) and a window, adopted from its last run or new; the server answers every op,
GENERATION from `Service::generation`, and ESTALE until INFO for a new window. ramdiskd, virtiod, nvmed, apple-ans,
rv-storage and sdhcid run on it. ufsd answers the same way from its own server (its library is tested without
dross-rt), and usbd's storage from its driver. A restarted apple-ans serves no disk: INFO and everything but GENERATION
and RESET answer ESTALE. `test-virtio.py provider-restart virtiod` restarts virtiod itself, as a disks-only `service`
line, under a writer.

A run that starts after a crash, with no handoff, can't know whether its last run took a request and never answered
it; the client, on a channel init holds open, would wait for that answer for good. So such a run sends one ESTALE
first, unasked. A client waiting for an answer takes it as its answer; one that wasn't waiting finds it, with any
ESTALE answers to requests the dead run left queued, as messages waiting before its next request, which a client takes
and drops (fsd `strays`), marking the disk stale. A client asking INFO or GENERATION skips 8-byte ESTALE answers that
arrive late. nvmed and usbd do this on x86 (user/service-check/test-x86-vm.py kills each under a writer).

`usbd %block-start=N %block-count=N` delegates only that physical block range.
Both values are required; count must be nonzero and the range must fit the device.
INFO reports the view size, READ/WRITE validate against it and then translate LBAs;
FLUSH flushes the same physical device. This supports partition and reserved-range
delegation. Do not expose a file's physical extent while its parent filesystem is
mounted or served. `fsd %uuid=UUID` validates the selected filesystem UUID before
mounting, journal replay or any write.

## Filesystem channel

Every request starts with a little-endian `u32 op`. Every reply starts with
`i64 status` (zero or a negative errno). Paths are UTF-8 bytes without a NUL,
absolute below the mount root; `..` components are rejected. The kernel serializes
requests per mount and consumes each response before exposing ordinary signals.
A mount serves other requests between the megabytes of a SNAPSHOT_ON or a MAP.

| Operation | Request after op | Success reply after status |
|---|---|---|
| LIST (1) | `u64 cookie, path` | `u64 next_cookie`, entries; zero cookie ends enumeration; removing an entry leaves a cookie good |
| SNAPSHOT (2) | path | `u64 size`, one transferred read-only memory object |
| SNAPSHOT_ON (17) | path, one transferred channel | none; SNAPSHOT's reply follows on that channel |
| CREATE (3) | `u32 mode, uid, gid, path` | none |
| TRUNCATE (4) | `u64 size, path` | none |
| WRITE (5) | `u64 offset, u32 path_len, path, data` | `u64 end_offset, written_count`; max offset means append |
| REMOVE (6) | `u32 directory, path` | none |
| RENAME (7) | `u32 directory, u32 old_len, old, new` | none |
| SYMLINK (8) | `u32 path_len, path, target` | none |
| SYNC (9) | none | none |
| SYNC_ON (21) | one transferred channel | none; SYNC's reply follows on that channel, and the mount serves other requests meanwhile |
| READ (10) | `u64 offset, u32 length, path` | bytes; at most 60 KiB |
| INFO (11) | none | `u8 writable` |
| SETATTR (12) | `u32 mode, uid, gid, path` | none; max fields mean unchanged |
| TIMES (13) | `u32 flags, u64 atime_ns, mtime_ns, path` | none; bits 0/1 select times |
| OPEN (14) | `u32 flags, path`, one transferred channel endpoint | none; endpoint becomes an open-inode service |
| STAT (15) | path | inode information |
| LINK (16) | `u32 old_len, old, new` | none |
| STATFS (18) | none | `u64 blocks, free_blocks, inodes, free_inodes, block_size` |
| UNMOUNT (19) | none | status, after the drain attempt; the server then exits |

The kernel is this server's only client, so it counts its own requests that may change
something, and asks for a file's details again only after one. A lookup beside a large
read of a mapped file needs no request at all. The one exception is a mapped file's
modification time when written back on the timer: it shows after the next change or msync.

LIST entries are `u32 mode, uid, gid, u64 size, mtime_ns, inode,
u16 name_len, target_len`, followed by name and symlink target.
Inode information is `u64 inode, size, atime_ns, mtime_ns, ctime_ns,
u32 mode, uid, gid, links`.
SNAPSHOT relinquishes all fsd mappings/handles before transferring the backing.

Open-inode endpoints accept READ (1: `u64 offset, u32 len`), WRITE (2: `u64 offset, data`), STAT (3), TRUNCATE (4: `u64 size`), SETATTR (5: `u32 mode,
uid, gid`), TIMES (6: `u32 flags, u64 atime_ns, mtime_ns`), SYNC (7) and
MAP (9: `u32 writable, u64 need`, one transferred channel). Their reply layouts match
the corresponding mount operations. MAP's own answer comes on the transferred channel:
one message for each part of its memory, `i64 status,
u32 parts`, with a handle, in file order. That channel then acts as an open-inode
endpoint, and its closing means nothing uses the memory.
The peer closing releases the inode without a blocking kernel destructor.

The mount's channel also answers op 20 with a read-only page: a little-endian `u64` at its start that goes up before the
reply to any change a native program makes through a file or directory capability. Whoever keeps what it read or looked up
from this channel reads the count at each use. Read-only mounts never change it.

## Validation

`linux/rwfs/crash-test.py` is the power-loss test, on disposable images. QEMU's disk is an NBD
server (`linux/rwfs/nbddisk.py`) with a volatile write cache: killing QEMU loses what wasn't flushed, or keeps any
subset, in any order. The guest runs creates, appends, renames, unlinks, fsyncs and msyncs and reports what became
durable; after each kill Linux's e2fsck replays the journal on a copy and must find nothing to repair, and everything
reported must be there, byte for byte. The crashed image then boots, fsd recovers it, e2fsck checks that, the guest checks
every file and carries on. Each run's log also gives crash points in between, checked without booting. Options test a
root with no archive (`--root`), shared mappings (`--mmap`), and a disk as Linux leaves it (`--linux-journal`).

It can't show that a physical disk or USB bridge honours SYNCHRONIZE CACHE, what a sector does when power fails
during its write (writes are lost or kept whole, at the 512-byte blocks QEMU sends), or how a real Linux kernel, rather
than e2fsck, reads the result. Removing either flush around the commit makes it fail.

`linux/rwfs/dir-test.sh` checks that scanning a directory while it changes returns each other entry once, `linux/rwfs/lock-test.sh` fcntl locks between processes, and `linux/rwfs/sqlite-test.py` real SQLite: two writers in
rollback and WAL modes, then power cuts during commits, every reported commit still there and integrity checks clean.
`linux/rwfs/root-test.sh` checks ordinary tools as root over two boots, `linux/rwfs/map-test.sh` shared mappings between
two processes over two boots, `linux/rwfs/large-map.sh` a large mapping with lookups beside it, and
`linux/rwfs/bench.py` throughput, counting flushes at the disk.

A block bitmap's checksum is checked once per cached copy. Whatever fills that buffer again (a read, journal replay, initializing a
group, an aborted transaction, eviction) clears the mark, so it can't outlive the bytes it checked.

A write takes its blocks as runs, each one bitmap update and one extent, in the same transaction as before. It picks the same
blocks as one at a time would.

`tests/run-adapter.sh` builds the exact C adapter on the host and uses disposable
images under `dross/target/fsd-adapter`. It checks separate-mount persistence,
write/flush-error propagation, read-only protection, interruption at four block-write
boundaries followed by journal recovery and clean e2fsck, unknown-feature rejection,
a sparse file larger than 5 GiB read across the 32-bit offset boundary,
open-unlinked data, hard links and replacement rename at ten interruption points.
A stored-seed fixture changes its UUID, indexes a 300-entry directory and reads an
external unwritten-extent tree; the image hash must remain unchanged. A deliberately
wrong stored seed with a valid superblock checksum must produce EIO without writes.
Recovery tests also crash after the final close and sync, without clean unmount,
across repeated mounts and ten last-close write cutpoints for each of the
1/2/4 KiB block sizes. Copies go directly to independent
Linux journal replay and a read-only full check before any lwext4 remount.
Correction diagnostics are failures even if e2fsck returns zero; ordinary journal
replay and automatic orphan-chain cleanup are expected recovery work.

With the staged Unix userland, run from `dross`:

```
PROFILE=release SMP=4 MEM=2G ./linux/disk-test.sh
PROFILE=release SMP=4 MEM=2G ./linux/disk-write-test.sh
PROFILE=release SMP=4 MEM=2G ./linux/disk-range-test.sh
PROFILE=release SMP=4 MEM=2G ./linux/disk-hardware-test.sh
```

The writable suite also checks fsync/fdatasync/syncfs, mode persistence, nested
directory rename with an open child, and reads beyond 5 GiB with 2 GiB RAM. It boots the same disposable USB image twice and checks persisted
contents, names, inode identity, hard-link counts and nanosecond timestamps.
Range tests hash guard regions before and after rejected boundary requests and
ordinary writes. Hardware-config tests also prove UUID rejection makes no disk
writes. These are correctness checks; no physical Mac Pro throughput was measured.

On 2026-11-03, the final service passed a physical Mac Pro 6,1 (INDITE) test on
a new 64 MiB image in a verified contiguous USB-file extent. Its parent filesystem
remained unmounted while dross served only the delegated block range. After
rewrite, verification and reboot to Linux, a raw copy went directly to journal-only
replay (without `-f`) and then `e2fsck -fn`, with no repair diagnostics or count
drift. Exact bytes, mode, nanosecond timestamps and concurrent-write chunks
persisted. Adjacent 64 KiB guard hashes were unchanged, and a full read-only check
of the parent USB filesystem was clean.

The tested fsd build is `6d2d2b925d7943c29d94eb0384929e9b035cb494e6d74f8b0b0077e8fe756ca4`.
The deployed stripped module is
`aa2b678928b05d4d43115259f6525a37ee6e5c94652912291de36b3b85a28bab`;
all its allocated ELF sections and its entry point match that build. Exact boot files
are recorded in `results/dross/hardware-20261103/fs-counter-fix-manifest.json`.
The independent recovery, parent check and physical boot logs are
`fs-counter-fix-independent.txt`, `fs-counter-fix-parent-e2fsck.txt` and
`fs-counter-fix-netlog.txt` in the same archive. The physical boot also passed
60 native and 28 POSIX checks. Physical recovery was tested by reboot; host
interruption tests stop between block writes. No throughput measurements were taken.

`%private-only=1` registers only the private stores (`%wifi-root=PATH` as `wifi`, `%bluetooth-root=PATH` as
`bluetooth`, `%settings-root=PATH` as `settings`): hallow's `/system` fsd on the internal dross-data partition keeps
Wi-Fi's saved networks, Bluetooth's paired devices and the desktop's settings there, away from the user's files and
data disk. Platforms with one disk give its fsd `%settings-root` alone. Each private root is hidden from every
other service of the same fsd, the other private store included.

`%files-channel-root=/` gives a directly granted `files` endpoint the filesystem
root while the broker's public `files` service stays confined to `%files-root`.
Hallow uses that private endpoint for boot updates beside `/home`; normal apps
receive only their broker view.
