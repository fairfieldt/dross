# filedisk

One file on a Windows partition, served as a block device: an ext4 image that Windows keeps as `C:\dross\data.img`,
which fsd mounts. It is for a machine whose disk stays Windows' (the Sony VAIO PCG-C1MSX: XP on NTFS at sector 63,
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

A second file is a second line with its own two channels. Its disk server must give it a channel of its own; nothing
in filedisk is shared between instances.

The image must be a whole number of 4 KiB blocks (mke2fs with 4 KiB blocks makes one). Copy it to Windows as a plain
file with Explorer, `copy` or `xcopy`. `fsutil file createnew` alone gives a file Windows hasn't written, which is
refused (see Uninitialized).

## A second file, copied: `%copy`

A driver that needs a file from Windows' own folders (firmware Dross must not ship, such as the VAIO camera's
microcode) gets it from the same filedisk line:

```
channel camera-microcode
service filedisk @wholedisk=block @image=disk %file=/dross/data.img @camera-microcode=copy
    %copy=/WINDOWS/system32/drivers/SONYMCAP.DAT
service mb86393d @camera-microcode=microcode ...
```

- `%copy`: the file's path, matched as `%file` is: on `%partition` when it is given, else on the one NTFS or FAT32
  partition that holds it.
- `copy`: its channel. A request is `FCQ1` and four zero bytes. The answer is `FCA1`, an i32 status and the u32
  size. With status 0 it carries one handle: new memory holding the file from its first byte, which the driver can
  read and map but not write. Anything after the file in that memory is zero. Status -5 (EIO) means the file was
  refused or couldn't be read, and -22 (EINVAL) means the request was malformed.

The file is checked as `%file` is, except for size: it may be any size from 1 byte to 1 MiB (`CopySize`). It is
found once per run, just after `%file`; the line still needs a `%file`, but the copy is served even when `%file` is
refused. It is only read: `%copy` never needs `%writable`. The run's log says `copying PATH on request` or
`not copying PATH: REASON`, and `copied PATH (N bytes, status S)` for each answer.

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
| `CopySize` | `%copy`'s file is empty or over 1 MiB | correct `%copy`: it names a small file a driver needs |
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
  is VAIO-shaped, with data.img in pieces. The cases are `serve`, `readonly` and `refuse`; see its header.

  The disk is the primary master of QEMU's PIIX IDE, driven by atad as the VAIO's will be, so filedisk is tested on
  the disk driver it will run on. Afterwards the host compares the image file with the one that went in, checks every
  changed byte is inside data.img's clusters, runs e2fsck, and reads what filetest wrote.

## Not yet proven

- **XP's own NTFS.** Every volume in the tests was made by mkntfs and written by libntfs-3g, not by Windows.
- **Real journal and hibernation states.** The `$LogFile` restart pages and `hiberfil.sys` contents XP leaves are
  modelled on ntfs-3g's checks, not taken from a machine.
- **The VAIO's disk controller.** atad was driven only on QEMU's PIIX IDE, not the VAIO's own controller.
