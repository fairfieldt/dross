//! Why filedisk won't serve, and what the user does about it, mostly from Windows. Every condition that stops it is one
//! variant here, so the service's log line and README.md's table come from one place.
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The `%file` path can't name a file.
    BadPath(&'static str),
    /// The disk's driver answered a read with an error.
    Read { sector: u64, status: i64 },
    /// The disk's driver gave no disk: its answer to INFO.
    NoDisk(i64),
    /// While served, the disk's driver came back and the file is no longer where it was.
    Moved,
    /// The disk's driver serves blocks of another size than 512 bytes.
    BlockSize(u32),
    /// Sector 0 holds no MBR partition table.
    NoTable,
    /// The MBR is GPT's protective one.
    Gpt,
    /// The partition table contradicts itself or the disk.
    BadTable(&'static str),
    /// `%partition=N` names no NTFS or FAT32 partition (`kind`: its type, if it exists).
    NoPartition { number: u32, kind: Option<u8> },
    /// No NTFS or FAT32 partition holds the path.
    NotFound,
    /// More than one does: these.
    Ambiguous(Vec<u32>),
    /// The partition's type says NTFS or FAT32 but its boot sector is another filesystem's.
    NotThisFilesystem,
    /// The volume's metadata contradicts itself: what.
    Corrupt(&'static str),
    /// A layout filedisk has not been tested on: what.
    Unsupported(&'static str),
    /// Two entries in one directory match a name of the path, as names compare on Windows.
    AmbiguousName,
    /// A name of the path before the last is a file.
    NotADirectory,
    /// The path names a directory.
    NotAFile,
    /// The file's size is not a whole number of 4 KiB blocks, or nothing.
    NotWholeBlocks { size: u64 },
    /// A read-only view copied whole (a `copyN`) that is empty or larger than filedisk copies.
    CopySize { size: u64, limit: u64 },
    /// The file's clusters reach outside its partition or volume: where.
    OutsidePartition(&'static str),
    /// The file's clusters overlap each other or the filesystem's own: what.
    Overlap(&'static str),
    /// The file shares clusters with another file this run serves as a `diskN` (its path): the later one in the line
    /// isn't served. A read-only view (`viewN`, `copyN`) is never refused for this.
    Shared(String),
    /// NTFS: a version filedisk has not been tested on.
    NtfsVersion { major: u8, minor: u8 },
    /// NTFS: the volume is marked dirty, or chkdsk did not finish (`$Volume` flags).
    VolumeDirty { flags: u16 },
    /// NTFS: `$LogFile` holds changes Windows has not finished (it did not shut down cleanly).
    LogNotClean,
    /// NTFS: `$LogFile` is version 2.0: Windows kept metadata cached for a fast restart.
    LogCached,
    /// NTFS: `hiberfil.sys` says Windows is hibernated, or is too short to say otherwise (as ntfs-3g decides).
    Hibernated,
    /// NTFS: the file's data is compressed.
    Compressed,
    /// NTFS: the file is encrypted (EFS).
    Encrypted,
    /// NTFS: the file is sparse.
    Sparse,
    /// NTFS: the file is a reparse point, or offline (its data is elsewhere).
    Elsewhere,
    /// NTFS: the file's data is kept inside its MFT record.
    Resident,
    /// NTFS: the file's run list has holes.
    Holes,
    /// NTFS: Windows has not written the file to its end (`initialized` of `size` bytes): it would read the rest as
    /// zeros, and may write zeros there over what was stored.
    Uninitialized { initialized: u64, size: u64 },
    /// NTFS: some of the file's clusters are free in `$Bitmap`.
    Unallocated,
    /// FAT32: the volume's clean-shutdown bit is clear, or its boot sector is marked dirty.
    FatDirty,
    /// FAT32: the volume's hard-error bit says Windows met a disk error.
    FatErrors,
    /// FAT32: the cluster chain ends before the file's size (`clusters` of `needed`), or runs past it.
    ChainLength { clusters: u64, needed: u64 },
    /// FAT32: another chain leads into the file's at `cluster`, or the file's chain meets itself.
    CrossLinked { cluster: u32 },
    /// FAT32: the chain holds a free, bad, reserved or out-of-range entry `value` at `cluster`.
    BadChain { cluster: u32, value: u32 },
    /// FAT32: the FAT's copies disagree about the file's chain.
    FatCopiesDiffer { cluster: u32 },
}

/// The chkdsk advice, for the volume's drive in Windows.
const CHKDSK: &str = "Start Windows, run `chkdsk C: /f` (for the drive that holds the image) and let it finish, which for \
    the system drive happens at the next restart, then shut Windows down from the Start menu";

impl Refusal {
    /// Why, in a sentence for the log.
    pub fn reason(&self) -> String {
        use Refusal::*;
        match self {
            BadPath(why) => alloc::format!("the %file path {why}"),
            Read { sector, status } => alloc::format!("the disk's driver refused to read sector {sector} (status {status})"),
            NoDisk(status) => alloc::format!("the disk's driver has no disk to give (status {status})"),
            Moved => "the disk's driver restarted, and the file is no longer where it was when serving began".into(),
            BlockSize(size) => alloc::format!("the disk's driver serves {size}-byte blocks; filedisk reads 512-byte-sector disks only"),
            NoTable => "sector 0 holds no MBR partition table".into(),
            Gpt => "the disk has a GPT partition table, which filedisk does not read".into(),
            BadTable(why) => alloc::format!("the partition table is inconsistent: {why}"),
            NoPartition { number, kind: Some(kind) } => alloc::format!("%partition={number} is of type {kind:#04x}, not NTFS (0x07) or FAT32 (0x0b, 0x0c)"),
            NoPartition { number, kind: None } => alloc::format!("the disk has no partition {number}"),
            NotFound => "no NTFS or FAT32 partition holds the file".into(),
            Ambiguous(numbers) => alloc::format!("partitions {numbers:?} each hold a file at that path"),
            NotThisFilesystem => "the partition's boot sector is not the filesystem its type says".into(),
            Corrupt(what) => alloc::format!("the filesystem's metadata is inconsistent: {what}"),
            Unsupported(what) => alloc::format!("filedisk has not been tested with {what}"),
            AmbiguousName => "two entries in one folder of the path have the same name but for case".into(),
            NotADirectory => "a name in the path before the last is a file, not a folder".into(),
            NotAFile => "the path names a folder".into(),
            NotWholeBlocks { size } => alloc::format!("the file is {size} bytes, not a whole number of 4 KiB blocks"),
            CopySize { size, limit } => alloc::format!("the file to copy is {size} bytes: filedisk copies from 1 to {limit}"),
            OutsidePartition(what) => alloc::format!("{what} reaches outside its partition"),
            Overlap(what) => alloc::format!("the file's clusters overlap {what}"),
            Shared(path) => alloc::format!("the file's clusters are also {path}'s, which this filedisk serves too"),
            NtfsVersion { major, minor } => alloc::format!("the volume is NTFS {major}.{minor}; filedisk is tested on NTFS 3.1 only"),
            VolumeDirty { flags } => alloc::format!("Windows has marked the volume for checking ($Volume flags {flags:#06x})"),
            LogNotClean => "Windows did not shut down cleanly: its NTFS journal ($LogFile) holds unfinished changes".into(),
            LogCached => "Windows kept the volume's metadata cached for a fast restart ($LogFile 2.0)".into(),
            Hibernated => "Windows is hibernated (hiberfil.sys holds a saved session)".into(),
            Compressed => "the file is compressed".into(),
            Encrypted => "the file is encrypted".into(),
            Sparse => "the file is sparse".into(),
            Elsewhere => "the file is a reparse point or offline: its data is not in its own clusters".into(),
            Resident => "the file is so small that Windows keeps it inside the MFT".into(),
            Holes => "the file has unallocated ranges (holes)".into(),
            Uninitialized { initialized, size } => alloc::format!("Windows has written only {initialized} of the file's {size} bytes \
                (its valid data length): it reads the rest as zeros and may zero what filedisk wrote there"),
            Unallocated => "some of the file's clusters are free in the volume's bitmap".into(),
            FatDirty => "Windows did not unmount the FAT32 volume cleanly".into(),
            FatErrors => "Windows recorded a disk error on the FAT32 volume".into(),
            ChainLength { clusters, needed } => alloc::format!("the file's cluster chain has {clusters} clusters where its size needs {needed}"),
            CrossLinked { cluster } => alloc::format!("the file's cluster chain is cross-linked at cluster {cluster}"),
            BadChain { cluster, value } => alloc::format!("the file's cluster chain holds entry {value:#010x} at cluster {cluster}"),
            FatCopiesDiffer { cluster } => alloc::format!("the FAT's copies disagree at cluster {cluster} of the file's chain"),
        }
    }

    /// What the user does about it.
    pub fn fix(&self) -> &'static str {
        use Refusal::*;
        match self {
            BadPath(_) => "Give %file as the path from the partition's root, ASCII, such as %file=/dross/data.img",
            Read { .. } | NoDisk(_) => "See the disk driver's log; filedisk tries again when it is restarted",
            Moved => "Nothing more is read or written; restart filedisk (initctl restart) to find the file again",
            Shared(_) => "Give each %file of filedisk's line a different image (two names of one file, or a hard link, share its clusters), or make the later one a read-only view (`viewN` for its `diskN`)",
            BlockSize(_) | NoTable | Gpt | BadTable(_) => "Dross serves files only from an MBR disk of 512-byte sectors, and changes no partition table",
            NoPartition { .. } => "Drop %partition, or give the number of the NTFS or FAT32 partition that holds the image",
            NotFound => "From Windows, put the image at the path %file names (such as C:\\dross\\data.img), or correct %file",
            Ambiguous(_) => "Add %partition=N to the filedisk line for the partition meant, or remove the other copy",
            NotThisFilesystem => "Give %partition=N for the partition that holds the image",
            Corrupt(_) | OutsidePartition(_) | Overlap(_) | Unallocated | FatErrors | ChainLength { .. } | CrossLinked { .. }
            | BadChain { .. } | FatCopiesDiffer { .. } | VolumeDirty { .. } => CHKDSK,
            Unsupported(_) | NtfsVersion { .. } => "Keep the image on an NTFS 3.1 (Windows XP or later) or FAT32 partition of 512-byte sectors and clusters of at most 64 KiB",
            AmbiguousName => "Rename one of the two (they can only have been made outside Windows), so that one name is left",
            NotADirectory | NotAFile => "Correct %file: it must name the image file, through folders",
            NotWholeBlocks { .. } => "Make the image a whole number of 4 KiB blocks, as mke2fs does with 4 KiB blocks, and copy it again",
            CopySize { .. } => "Correct the copied file's %file: a copy is a small file a driver needs (such as its microcode), not an image",
            LogNotClean | FatDirty => "Start Windows, let it finish starting, then shut it down from the Start menu (Turn Off Computer, Turn Off)",
            LogCached | Hibernated => "Start Windows (it resumes), then shut it down from the Start menu (Turn Off Computer, Turn Off), not Hibernate or Stand By",
            Compressed => "In Windows, Properties of the file, Advanced: clear \"Compress contents to save disk space\" (or run `compact /u` on it)",
            Encrypted => "In Windows, Properties of the file, Advanced: clear \"Encrypt contents to secure data\" (or run `cipher /d` on it)",
            Sparse | Holes | Elsewhere => "In Windows, copy the file to a new name (`copy data.img data.new`), delete the old one and rename the copy: a copy is written whole",
            Resident => "Use an image of at least 4 KiB (a real ext4 image is megabytes)",
            Uninitialized { .. } => "In Windows, run `fsutil file setvaliddata` on the file with its size in bytes (a file from `fsutil file createnew` needs this), or copy the file to a new name and use the copy",
        }
    }
}

/// A refusal, and the partition it was found on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub partition: Option<u32>,
    pub refusal: Refusal,
    /// It stopped a search of every partition for the path; pinning another partition would skip this one.
    pub searching: bool,
}

impl Refused {
    pub fn disk(refusal: Refusal) -> Self {
        Self { partition: None, refusal, searching: false }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if let Some(number) = self.partition {
            write!(f, "partition {number}: ")?;
        }
        write!(f, "{}. {}", self.refusal.reason(), self.refusal.fix())?;
        if self.searching {
            write!(f, " (this partition was being searched for the path: if the image is on another, give %partition=N for it)")?;
        }
        Ok(())
    }
}
