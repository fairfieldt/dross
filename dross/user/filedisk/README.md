# filedisk

Files on a Windows partition, each served as a block device: an ext4 image that Windows keeps as `C:\dross\data.img`,
which fsd mounts, and on the Sony VAIO the boot slots' FAT image `D:\dross\boot.img`, which boot-update writes. It is for a machine whose disk stays Windows' (the Sony VAIO PCG-C1MSX: XP on NTFS at sector 63,
MBR and partition table never written), so that Dross gets a filesystem of its own without repartitioning.

```
atad (the whole IDE disk) --block--> filedisk --block--> fsd
```

filedisk is a block client of the disk's server and a block server of the file (dross_rt::protocol::block, with the
restart handshake). It reads the MBR, the volume and the file's extent map, and after that it writes only inside the
file's clusters.

## The init line

```
channel wholedisk
channel image
service atad ... @wholedisk=disk
service filedisk @wholedisk=block @image=disk %file=/dross/data.img %writable=1
service fsd @image=block ... %writable=1
```

- `block`: the whole disk, a channel to its block server. It must have 512-byte sectors.
- `disk`: the channel the file is served on, in 512-byte blocks.
- `%file`: the file's path from the partition's root. Either slash works, and case doesn't matter: `/dross/data.img`,
  `\DROSS\DATA.IMG` and 8.3 names such as `\DOCUME~1\...` all work. It must be printable ASCII. Names with non-ASCII
  letters never match.
- `%partition=N`: only this partition. Primary partitions are 1-4 and logical ones 5 on, as Linux numbers them.
  Without it the path must be on exactly one NTFS (0x07) or FAT32 (0x0b, 0x0c) partition. A partition with one of
  those types that holds another filesystem (exFAT also uses 0x07) is skipped.
- `%writable=1`: serve writes. Without it every WRITE is refused (EROFS), and filedisk never writes the disk at all.
- `%window=N`: the bytes of the window shared with the client, which is the most one READ or WRITE moves. A power of
  two from 64 KiB (fsd's cache chunk, which it reads whole) to 1 MiB, the default. The window is memory for the life
  of the run, so give a client that reads a little at a time a small one: the VAIO's boot-image reads 64 KiB a fault.
  Any other value is logged and the default used.

More files of the same disk go on the same line, each with a channel and values of its own, numbered from 2 (up to
4): `@slots=disk2 %file2=/dross/boot.img %partition2=5 %writable2=1`. A disk's server serves one client, so one run
of filedisk serves every file of a disk, through one block client. The Sony VAIO's line serves D:'s data.img to fsd
and D:'s boot.img to boot-update (desktop/oscar/platforms/vaio.toml). Each file is found, checked and refused on its
own, and a refused one answers EIO while the others are served. No two `diskN` files may share a byte of the disk:
one whose clusters meet those of a `diskN` before it on the line isn't served (`Shared`), so each client still
writes only inside its own file. Read-only views (below) are exempt, because they are never written. A restart of the disk's server is noticed by whichever request meets it first, and every file
is found again then; a stopping run hands every window to the next.

The image must be a whole number of 4 KiB blocks (mke2fs with 4 KiB blocks makes one). Copy it to Windows as a plain
file with Explorer, `copy` or `xcopy`. `fsutil file createnew` alone gives a file Windows hasn't written, which is
refused (see Uninitialized).

## Read-only views: `viewN` and `copyN`

A file of the line can be a read-only view, with `viewN` or `copyN` in place of `diskN`. Its `%fileN` and
`%partitionN` work as any file's, and its partition may be another than the other files'. A view:

- is never written. `%writableN` is ignored, and nothing about it needs atad's `%writable`;
- may share clusters with any file of the line, a file served writable included. The same path twice, once as a
  `diskN` and once as a `viewN`, is a view of the served file. Nothing is checked against a view, and it is checked
  against nothing (`Shared` never applies to it);
- is read at the time of each request, through the same block client as the other files. A write to the same
  clusters through a writable file shows in the view at the view's next read, since filedisk keeps no cache. A
  client that needs the bytes to stay put while it reads (a pager over the booted image, say) has to agree that with
  the file's writer: the view does not freeze them;
- is found again, with the others, when the disk's server restarts, and refused on its own (EIO) if it moved.

The two forms differ only in how the client reads the view:

- `viewN`: served as a block device, as a `diskN` without `%writableN`: 512-byte blocks, the file checked as a
  served one is (a whole number of 4 KiB), every WRITE refused with EROFS, and FLUSH a no-op. Its window is handed
  to the next run at a stop, as a `diskN`'s is. The log says `serving PATH as a read-only view: ...`.
- `copyN`: the whole file in one piece of memory. This is for a driver that needs a file from Windows' own folders,
  such as firmware Dross must not ship. The file may be any size from 1 byte to 1 MiB (`CopySize`), not only whole
  4 KiB blocks.
  - A request is `FCQ1` and four zero bytes. The answer is `FCA1`, an i32 status and the u32 size.
  - With status 0 the answer carries one handle: new memory holding the file from its first byte. The driver can
    read and map it but not write it. Anything after the file in that memory is zero.
  - Status -5 (EIO) means the file was refused or couldn't be read, and -22 (EINVAL) means the request was malformed.
  - The log says `copying PATH on request: ...` when the run starts and `copied PATH (N bytes, status S)` for each
    answer.

A refused view says `not serving PATH: REASON` (`viewN`) or `not copying PATH: REASON` (`copyN`), as any file does.

The VAIO's desktop line serves D:'s two files and copies the camera's microcode from C: (partition 1):

```
channel camera-microcode
service filedisk @ata=block @disk=disk %file=/dross/data.img %partition=5 %writable=1 @bootslots=disk2
    %file2=/dross/boot.img %partition2=5 %writable2=1 @camera-microcode=copy3
    %file3=/WINDOWS/system32/drivers/SONYMCAP.DAT %partition3=1
service mb86393d @+camera-microcode=microcode ...
```

A block view of the booted image, beside the writable boot slots, is a fourth file, read by boot-image a fault at a
time through a small window. The optional camera copy at position 3 need not be present for it to work: `@bootview=view4 %file4=/dross/boot.img %partition4=5 %window4=65536`.

On a fresh connection or after the underlying disk driver restarts, filedisk sends one RESET and
waits for its nonce before asking for INFO and the window. The same 60-second deadline covers
RESET, INFO and GENERATION. A slow atad can complete its read qualification, but a missed
deadline refuses the map, rather than taking a late RESET for another answer or writing from
an old window. Restart filedisk once the provider is healthy to try opening a refused file again.

## When it won't serve

Every run checks everything below and writes one line saying what is wrong and what to do, mostly from Windows:
`filedisk: not serving /dross/data.img: partition 1: Windows is hibernated (hiberfil.sys holds a saved session).
Start Windows (it resumes), then shut it down from the Start menu (Turn Off Computer, Turn Off), not Hibernate or
Stand By`. Then it answers every request with EIO, so fsd fails its mount at once instead of waiting.

`CHKDSK` below stands for: "Start Windows, run `chkdsk C: /f` (for the drive that holds the image) and let it
finish, which for the system drive happens at the next restart, then shut Windows down from the Start menu".

| Condition (`Refusal`) | What is checked | The fix in the log line |
|---|---|---|
| `VolumeDirty` | `$Volume`'s dirty flag (0x0001), or chkdsk underway (0x4000) | CHKDSK |
| `LogNotClean` | `$LogFile` has a restart page whose client is in use and whose clean flag is clear. No readable restart page counts too. These are ntfs-3g's `ntfs_check_logfile` checks | Start Windows, let it finish starting, then shut it down from the Start menu |
| `LogCached` | `$LogFile` version 2.0 (Windows 8's fast startup) | Start Windows, then shut it down from the Start menu, not Hibernate |
| `Hibernated` | `hiberfil.sys` starts `hibr` or `HIBR`, or is under 4 KiB (ntfs-3g's `ntfs_volume_check_hiberfile`). A missing file passes, and so does one starting `wake` | Start Windows (it resumes), then shut it down from the Start menu, not Hibernate or Stand By |
| `NtfsVersion` | NTFS other than 3.1 (XP's) | Keep the image on an NTFS 3.1 or FAT32 partition |
| `Unsupported` | sectors other than 512 bytes, clusters over 64 KiB, MFT records other than 1, 2 or 4 KiB, compressed or encrypted metadata files | as for NtfsVersion |
| `Corrupt` | metadata that contradicts itself, among them: a torn record (update sequence mismatch), `$MFTMirr` unlike `$MFT`, a reference to a record not in use, run lists that don't cover their range | CHKDSK |
| `Compressed`, `Encrypted`, `Sparse` | the attribute's flags or `$STANDARD_INFORMATION`'s | clear Compress (`compact /u`) or Encrypt (`cipher /d`); for Sparse, copy the file to a new name |
| `Elsewhere` | a reparse point or offline file | copy the file to a new name |
| `Resident` | the data is kept inside the MFT record (a tiny file) | use a real image |
| `Holes` | a run with no clusters | copy the file to a new name |
| `Uninitialized` | the valid data length is under the size: Windows reads the rest as zeros and may zero it | `fsutil file setvaliddata`, or copy the file |
| `Unallocated` | a cluster of the file free in `$Bitmap` | CHKDSK |
| `Overlap` | the file's clusters overlap `$MFT`, `$MFTMirr`, `$LogFile`, `$Bitmap`, `$Boot` or the boot sectors, or each other | CHKDSK |
| `OutsidePartition` | the volume, a run, or the file reaches past its partition | CHKDSK |
| `NotWholeBlocks` | the size isn't a whole number of 4 KiB | make the image a whole number of 4 KiB blocks |
| `CopySize` | a `copyN` view is empty or over 1 MiB | correct `%fileN`: a copy is a small file a driver needs |
| `FatDirty` | FAT32: FAT[1]'s clean-shutdown bit clear, or the boot sector's dirty flag (fastfat's) set | Start Windows, then shut it down from the Start menu |
| `FatErrors` | FAT32: FAT[1]'s no-hard-error bit clear | CHKDSK |
| `ChainLength` | the cluster chain is not exactly as long as the size needs. This includes a chain that loops | CHKDSK |
| `BadChain` | a free, bad, reserved or out-of-range entry in the chain | CHKDSK |
| `CrossLinked` | a cluster of the chain is also in another chain, or twice in this one (a whole-FAT scan) | CHKDSK |
| `FatCopiesDiffer` | the FAT's mirrored copies disagree on the chain | CHKDSK |
| `NotFound`, `Ambiguous` | no partition, or more than one, holds the path | put the image there, or give `%partition=N` |
| `AmbiguousName` | two names in one folder that differ only in case (POSIX names, made outside Windows) | rename one |
| `NotAFile`, `NotADirectory`, `BadPath` | the path names a folder, goes through a file, or can't name a file | correct `%file` |
| `NoPartition` | `%partition=N` is missing or not NTFS/FAT32 | drop or correct `%partition` |
| `NoTable`, `Gpt`, `BadTable`, `BlockSize` | no MBR, a GPT disk, an inconsistent table or EBR chain, or blocks that aren't 512 bytes | only an MBR disk of 512-byte sectors is served |
| `NoDisk`, `Read` | the disk's server gave no disk, or refused a read | see the disk driver's log |
| `Moved` | the disk's server restarted, and the file is no longer where it was | restart filedisk |
| `Shared` | a `diskN` file's clusters meet those of a `diskN` before it on the same line (two names of one file) | give each `%file` its own image, or make the later one a read-only view (`viewN`) |

## Why writing through the map is safe

1. **The library can't write.** `Disk`, what `locate` reads through, has no write. The one write path is
   `io::write_through`. It splits a request where the file is split, checks every piece with `Map::holds`, and sends
   nothing unless every byte lies in the file's ranges.
2. **The map is the file's clusters and only those.** It comes from the file's own run list or cluster chain, and it
   is checked as it is built:
   - it covers the file from byte 0 to its size with no gap;
   - it stops at the size, so the unused end of the last cluster is never written;
   - it lies inside the partition, and no byte of it is used twice.
   For NTFS, every cluster must also be allocated in `$Bitmap` and lie outside NTFS's own files. For FAT32, a scan of
   the whole FAT finds any other chain that reaches the file's clusters.
3. **Windows has nothing pending that would move them.** A hibernated Windows would write its old view of the
   volume back on resume. A journal with unfinished transactions would be replayed on Windows' next mount. A dirty
   volume would be "repaired" by chkdsk. Any of these could move or free the file's clusters under Dross's writes,
   so each is refused (they are ntfs-3g's own checks for a read-write mount). The valid data length must reach the
   end, or Windows would read zeros or zero the tail.
4. **No metadata is ever written:** no directory entry, FAT, MFT record, bitmap, journal or timestamp. So the
   volume is the one Windows left, apart from the bytes inside the file. The cost: Windows still shows the image's
   old modification time, and a backup that goes by time stamps won't see the changes.
5. **Each run starts again from the disk.** Every start reads the MBR, the volume and the file again. When the
   disk's server restarts under a run, the run finds the file again and resends a request only if the map is
   unchanged.

## Tests

- `cargo test -p filedisk` runs over a real disk (`tests/fixtures/xp.img.gz`, 738 KB, 77 MB inflated). It has:
  - an MBR with NTFS at sector 63;
  - an extended partition with a FAT32 volume and a second NTFS volume;
  - a file in 1400 runs through `$ATTRIBUTE_LIST` (six extension records, the list non-resident);
  - a FAT32 file in 128 pieces;
  - nested folders with long mixed-case names and 8.3 names.

  Every good file must:
  - map to exactly the clusters the tools reported;
  - read back with its contents;
  - take a new pattern written through the map in uneven requests that changes no other byte of the disk.

  64 cases each patch the disk and expect their refusal. For the journal and hibernation cases, ntfs-3g's own mount
  agrees (`oracle` lines). 1500 damaged disks and a disk cut at every 997th sector must never panic, read without
  end, or map outside the partition.

  `tools/make-fixtures.py HOST DIR` makes the fixture again. It builds FAT32 here with mtools, NTFS on HOST with
  mkntfs and libntfs-3g, and needs no root. The manifest names the tool versions and the disk's SHA-256.
- `test-qemu.py HOST DIR` builds and boots on the 32-bit kernel (KVM on HOST, or `ACCEL=tcg CPU=pentium`). The disk
  is VAIO-shaped, with data.img in pieces. The cases are `serve`, `readonly`, `refuse`, `two` (three files on one
  line: data.img to fsd, D:'s boot.img to boot-update, and data.img again under another name, which is refused) and
  `views` (the VAIO's line with a copy from C: and a block view of the writable boot.img, read as it is written);
  see its header.

  The disk is the primary master of QEMU's PIIX IDE, driven by atad as the VAIO's will be, so filedisk is tested on
  the disk driver it will run on. Afterwards the host compares the image file with the one that went in, checks every
  changed byte is inside data.img's clusters, runs e2fsck, and reads what filetest wrote.

## Not yet proven

- **XP's own NTFS.** Every volume in the tests was made by mkntfs and written by libntfs-3g, not by Windows.
- **Real journal and hibernation states.** The `$LogFile` restart pages and `hiberfil.sys` contents XP leaves are
  modelled on ntfs-3g's checks, not taken from a machine.
- **The VAIO's disk controller.** atad was driven only on QEMU's PIIX IDE, not the VAIO's own controller.
