//! The modem's firmware as a normal OS finds it: the active slot's `modem_a` or
//! `modem_b` partition, a FAT16/32 volume, and its `image/` files. Pure and read
//! only: a reader over the partition's bytes, the slot choice from the GPT and
//! the MSS bundle that `driver/qcom-mss/tools/pack-modem.py` packs, byte for
//! byte. Nothing here writes, and FAT12 or anything malformed is refused.
use alloc::{string::String, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatError {
    /// Not a FAT16/32 volume this reader accepts.
    Format,
    /// A name, cluster or size outside the volume.
    Range,
    /// No such file or directory.
    NotFound,
    /// The partition could not be read.
    Read,
}
pub type Result<T> = core::result::Result<T, FatError>;

/// The partition's bytes. `offset` counts from the partition's first byte.
pub trait Bytes {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fat16,
    Fat32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    first_cluster: u32,
    pub size: u32,
    directory: bool,
}

struct Layout {
    kind: Kind,
    sector: u64,
    cluster: u64,
    fat_at: u64,
    root_at: u64,
    root_bytes: u64,
    data_at: u64,
    clusters: u32,
    root_cluster: u32,
}

pub struct Fat<B: Bytes> {
    bytes: B,
    kind: Kind,
    sector: u64,
    cluster: u64,
    fat_at: u64,
    root_at: u64,
    root_bytes: u64,
    data_at: u64,
    clusters: u32,
    root_cluster: u32,
}

fn le16(b: &[u8], at: usize) -> u64 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u64
}
fn le32(b: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as u64
}

/// "modem.b00" as a directory entry spells it: "MODEM   B00".
pub fn short_name(name: &str) -> Option<[u8; 11]> {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || !name.is_ascii() || ext.contains('.') {
        return None;
    }
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(base.as_bytes());
    out[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
    out.make_ascii_uppercase();
    Some(out)
}

impl<B: Bytes> Fat<B> {
    fn layout(bytes: &mut B, size: u64) -> Result<Layout> {
        let mut boot = [0u8; 512];
        bytes.read(0, &mut boot)?;
        let sector = le16(&boot, 11);
        let per_cluster = boot[13] as u64;
        let reserved = le16(&boot, 14);
        let fats = boot[16] as u64;
        let root_entries = le16(&boot, 17);
        let total = if le16(&boot, 19) != 0 { le16(&boot, 19) } else { le32(&boot, 32) };
        let fat_sectors = if le16(&boot, 22) != 0 { le16(&boot, 22) } else { le32(&boot, 36) };
        if boot[510..] != [0x55, 0xaa]
            || !matches!(sector, 512 | 1024 | 2048 | 4096)
            || !per_cluster.is_power_of_two()
            || per_cluster > 128
            || reserved == 0
            || !(1..=2).contains(&fats)
            || fat_sectors == 0
            || total.checked_mul(sector).is_none_or(|n| n > size)
        {
            return Err(FatError::Format);
        }
        let root_bytes = root_entries * 32;
        let root_sectors = root_bytes.div_ceil(sector);
        let meta = reserved + fats * fat_sectors + root_sectors;
        let data_sectors = total.checked_sub(meta).ok_or(FatError::Format)?;
        let clusters = data_sectors / per_cluster;
        let kind = match clusters {
            0..4085 => return Err(FatError::Format),
            4085..65525 if root_entries != 0 => Kind::Fat16,
            65525.. if root_entries == 0 => Kind::Fat32,
            _ => return Err(FatError::Format),
        };
        let width = if kind == Kind::Fat16 { 2 } else { 4 };
        if fat_sectors * sector < (clusters + 2) * width {
            return Err(FatError::Format);
        }
        Ok(Layout {
            kind,
            sector,
            cluster: per_cluster * sector,
            fat_at: reserved * sector,
            root_at: (reserved + fats * fat_sectors) * sector,
            root_bytes,
            data_at: meta * sector,
            clusters: clusters as u32,
            root_cluster: if kind == Kind::Fat32 { le32(&boot, 44) as u32 } else { 0 },
        })
    }

    /// `size` is the partition's length in bytes. On a refusal the reader comes
    /// back with the error, so its owner can finish it.
    pub fn open(mut bytes: B, size: u64) -> core::result::Result<Self, (FatError, B)> {
        match Self::layout(&mut bytes, size) {
            Ok(l) => Ok(Self {
                bytes,
                kind: l.kind,
                sector: l.sector,
                cluster: l.cluster,
                fat_at: l.fat_at,
                root_at: l.root_at,
                root_bytes: l.root_bytes,
                data_at: l.data_at,
                clusters: l.clusters,
                root_cluster: l.root_cluster,
            }),
            Err(e) => Err((e, bytes)),
        }
    }

    fn next(&mut self, cluster: u32) -> Result<Option<u32>> {
        let width = if self.kind == Kind::Fat16 { 2 } else { 4 };
        let mut b = [0u8; 4];
        self.bytes.read(self.fat_at + cluster as u64 * width, &mut b[..width as usize])?;
        let value = u32::from_le_bytes(b) & 0x0fff_ffff;
        let end = if self.kind == Kind::Fat16 { value >= 0xfff8 } else { value >= 0x0fff_fff8 };
        if end {
            return Ok(None);
        }
        if value < 2 || value >= self.clusters + 2 {
            return Err(FatError::Range);
        }
        Ok(Some(value))
    }

    /// The clusters of a chain, at most `limit` of them.
    fn chain(&mut self, first: u32, limit: u64) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        let mut at = Some(first);
        while let Some(cluster) = at {
            if cluster < 2 || cluster >= self.clusters + 2 || out.len() as u64 >= limit {
                return Err(FatError::Range);
            }
            out.push(cluster);
            at = self.next(cluster)?;
        }
        Ok(out)
    }

    fn cluster_at(&self, cluster: u32) -> u64 {
        self.data_at + (cluster as u64 - 2) * self.cluster
    }

    /// The raw entries of a directory: the FAT16 root region, or a cluster chain.
    fn directory(&mut self, of: Option<Entry>) -> Result<Vec<u8>> {
        let (regions, limit): (Vec<(u64, u64)>, u64) = match (of, self.kind) {
            (None, Kind::Fat16) => (alloc::vec![(self.root_at, self.root_bytes)], self.root_bytes),
            (None, Kind::Fat32) => {
                let chain = self.chain(self.root_cluster, 4096)?;
                (chain.iter().map(|c| (self.cluster_at(*c), self.cluster)).collect(), 0)
            }
            (Some(e), _) => {
                let chain = self.chain(e.first_cluster, 4096)?;
                (chain.iter().map(|c| (self.cluster_at(*c), self.cluster)).collect(), 0)
            }
        };
        let _ = limit;
        let mut out = Vec::new();
        for (at, n) in regions {
            let start = out.len();
            out.resize(start + n as usize, 0);
            self.bytes.read(at, &mut out[start..])?;
        }
        Ok(out)
    }

    fn lookup(&mut self, of: Option<Entry>, name: &str) -> Result<Entry> {
        let want = short_name(name).ok_or(FatError::NotFound)?;
        let entries = self.directory(of)?;
        for raw in entries.chunks_exact(32) {
            match raw[0] {
                0 => break,
                0xe5 => continue,
                _ => {}
            }
            let attr = raw[11];
            if attr & 0x0f == 0x0f || attr & 0x08 != 0 || raw[..11] != want {
                continue;
            }
            let hi = if self.kind == Kind::Fat32 { le16(raw, 20) << 16 } else { 0 };
            return Ok(Entry { first_cluster: (hi | le16(raw, 26)) as u32, size: le32(raw, 28) as u32, directory: attr & 0x10 != 0 });
        }
        Err(FatError::NotFound)
    }

    /// An entry by its path, such as `["image", "modem.mdt"]`. Short names only;
    /// every component but the last must be a directory.
    pub fn find(&mut self, path: &[&str]) -> Result<Entry> {
        let mut at: Option<Entry> = None;
        for name in path {
            if at.is_some_and(|e| !e.directory) {
                return Err(FatError::NotFound);
            }
            at = Some(self.lookup(at, name)?);
        }
        at.ok_or(FatError::NotFound)
    }

    /// The whole file, handed to `sink` cluster by cluster with its offset.
    pub fn read(&mut self, file: &Entry, sink: &mut dyn FnMut(u64, &[u8]) -> Result<()>) -> Result<()> {
        if file.directory {
            return Err(FatError::NotFound);
        }
        let size = file.size as u64;
        if size == 0 {
            return Ok(());
        }
        let clusters = size.div_ceil(self.cluster);
        let chain = self.chain(file.first_cluster, clusters)?;
        if chain.len() as u64 != clusters {
            return Err(FatError::Range);
        }
        let mut buffer = alloc::vec![0u8; self.cluster as usize];
        let mut done = 0u64;
        for cluster in chain {
            let n = (size - done).min(self.cluster) as usize;
            self.bytes.read(self.cluster_at(cluster), &mut buffer[..n])?;
            sink(done, &buffer[..n])?;
            done += n as u64;
        }
        Ok(())
    }

    pub fn sector_bytes(&self) -> u64 {
        self.sector
    }
    /// The partition reader back, to finish it.
    pub fn into_bytes(self) -> B {
        self.bytes
    }
}

/// The MSS bundle layout of pack-modem.py: "DROSSMSS", version 1, part count,
/// total length, then per part (id u16, 6 zero bytes, offset u64, size u64),
/// then the parts in order. `modem.mdt` is id 65535, `modem.bNN` is NN.
pub fn bundle_header(parts: &[(u16, u64)]) -> Option<Vec<u8>> {
    if !(2..=129).contains(&parts.len()) || parts[0].0 != 0xffff || parts.iter().any(|p| p.1 == 0) {
        return None;
    }
    let mut offset = 24 + 24 * parts.len() as u64;
    let total = parts.iter().try_fold(offset, |a, p| a.checked_add(p.1))?;
    if total > 256 << 20 {
        return None;
    }
    let mut out = Vec::with_capacity(offset as usize);
    out.extend_from_slice(b"DROSSMSS");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    for (id, size) in parts {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&[0; 6]);
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        offset += size;
    }
    Some(out)
}

/// The names of the parts pack-modem.py takes, in its order, from the files present.
pub fn bundle_parts(mut present: impl FnMut(&str) -> bool) -> Vec<(u16, String)> {
    let mut parts = alloc::vec![(0xffffu16, String::from("modem.mdt"))];
    for n in 0..128u16 {
        let name = alloc::format!("modem.b{n:02}");
        if present(&name) {
            parts.push((n, name));
        }
    }
    parts
}

/// The active slot from the GPT's `boot_a`/`boot_b` attributes: Qualcomm's A/B
/// active bit is 50. Exactly one may be set.
pub fn active_slot(partitions: &[(String, u64)]) -> Option<char> {
    const ACTIVE: u64 = 1 << 50;
    // Exactly one entry of each name: a duplicate is refused, not resolved.
    let flag = |name: &str| {
        let mut named = partitions.iter().filter(|(n, _)| n == name);
        let (_, attributes) = named.next()?;
        named.next().is_none().then_some(attributes & ACTIVE != 0)
    };
    match (flag("boot_a")?, flag("boot_b")?) {
        (true, false) => Some('a'),
        (false, true) => Some('b'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    struct Image(Vec<u8>);
    impl Bytes for Image {
        fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
            let o = offset as usize;
            out.copy_from_slice(self.0.get(o..o + out.len()).ok_or(FatError::Read)?);
            Ok(())
        }
    }

    const SECTOR: usize = 512;
    const PER: usize = 4;
    const CLUSTER: usize = SECTOR * PER;
    const FAT_SECTORS: usize = 17;
    const ROOT_SECTORS: usize = 32;

    /// A small FAT16 volume (the real 4096-byte-sector one is the ignored test
    /// below), with an `image/` directory and files whose clusters run backwards.
    fn volume(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let total = 1 + FAT_SECTORS + ROOT_SECTORS + 4100 * PER;
        let mut v = alloc::vec![0u8; total * SECTOR];
        let b = &mut v[..512];
        b[0..3].copy_from_slice(&[0xeb, 0x3c, 0x90]);
        b[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
        b[13] = PER as u8;
        b[14..16].copy_from_slice(&1u16.to_le_bytes());
        b[16] = 1;
        b[17..19].copy_from_slice(&512u16.to_le_bytes());
        b[19..21].copy_from_slice(&0u16.to_le_bytes());
        b[22..24].copy_from_slice(&(FAT_SECTORS as u16).to_le_bytes());
        b[32..36].copy_from_slice(&(total as u32).to_le_bytes());
        b[510] = 0x55;
        b[511] = 0xaa;
        let fat_at = SECTOR;
        let root_at = (1 + FAT_SECTORS) * SECTOR;
        let data_at = root_at + ROOT_SECTORS * SECTOR;
        let mut fat: Vec<u16> = alloc::vec![0; 4102];
        fat[0] = 0xfff8;
        fat[1] = 0xffff;
        // image/ at cluster 2; files from cluster 3, each chain written backwards.
        fat[2] = 0xffff;
        let mut next = 3usize;
        let mut image_dir = Vec::new();
        for (name, data) in files {
            let n = data.len().div_ceil(CLUSTER).max(1);
            let clusters: Vec<usize> = (next..next + n).rev().collect();
            next += n;
            for (i, c) in clusters.iter().enumerate() {
                fat[*c] = if i + 1 == n { 0xffff } else { clusters[i + 1] as u16 };
                let chunk = &data[(i * CLUSTER).min(data.len())..((i + 1) * CLUSTER).min(data.len())];
                let at = data_at + (*c - 2) * CLUSTER;
                v[at..at + chunk.len()].copy_from_slice(chunk);
            }
            let mut e = [0u8; 32];
            e[..11].copy_from_slice(&short_name(name).unwrap());
            e[26..28].copy_from_slice(&(clusters[0] as u16).to_le_bytes());
            e[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
            image_dir.extend_from_slice(&e);
        }
        for (i, f) in fat.iter().enumerate() {
            v[fat_at + 2 * i..fat_at + 2 * i + 2].copy_from_slice(&f.to_le_bytes());
        }
        // A long-name entry and a volume label before the real one, as Windows-made volumes have.
        let mut root = Vec::new();
        let mut label = [b' '; 32];
        label[11] = 0x08;
        root.extend_from_slice(&label);
        let mut lfn = [0u8; 32];
        lfn[0] = 0x41;
        lfn[11] = 0x0f;
        root.extend_from_slice(&lfn);
        let mut dir = [0u8; 32];
        dir[..11].copy_from_slice(&short_name("image").unwrap());
        dir[11] = 0x10;
        dir[26..28].copy_from_slice(&2u16.to_le_bytes());
        root.extend_from_slice(&dir);
        v[root_at..root_at + root.len()].copy_from_slice(&root);
        let at = data_at;
        v[at..at + image_dir.len()].copy_from_slice(&image_dir);
        v
    }

    fn read_all(fat: &mut Fat<Image>, path: &[&str]) -> Result<Vec<u8>> {
        let e = fat.find(path)?;
        let mut out = alloc::vec![0u8; e.size as usize];
        fat.read(&e, &mut |at, b| {
            out[at as usize..at as usize + b.len()].copy_from_slice(b);
            Ok(())
        })?;
        Ok(out)
    }

    fn data(seed: u8, n: usize) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[test]
    fn files_in_image_read_back_whole_across_scattered_clusters() {
        let mdt = data(1, 7000);
        let b00 = data(2, 3 * CLUSTER + 5);
        let img = volume(&[("modem.mdt", mdt.clone()), ("modem.b00", b00.clone()), ("mba.mbn", data(3, CLUSTER))]);
        let n = img.len() as u64;
        let mut fat = Fat::open(Image(img), n).map_err(|e| e.0).unwrap();
        assert_eq!(read_all(&mut fat, &["image", "modem.mdt"]).unwrap(), mdt);
        assert_eq!(read_all(&mut fat, &["IMAGE", "MODEM.B00"]).unwrap(), b00);
        assert_eq!(fat.find(&["image", "wlanmdsp.mbn"]), Err(FatError::NotFound));
        assert_eq!(fat.find(&["modem.mdt"]), Err(FatError::NotFound));
        assert_eq!(fat.find(&["image", "modem.mdt", "x"]), Err(FatError::NotFound));
        assert_eq!(fat.find(&["image"]).map(|e| e.directory), Ok(true));
    }

    #[test]
    fn a_broken_volume_or_chain_is_refused() {
        let img = volume(&[("modem.mdt", data(1, 40000))]);
        let n = img.len() as u64;
        let mut bad = img.clone();
        bad[510] = 0;
        assert!(Fat::open(Image(bad), n).is_err());
        assert!(Fat::open(Image(img.clone()), n / 2).is_err(), "a volume larger than its partition");
        // Point the file's last cluster at a free one: the chain ends early.
        let mut cut = img.clone();
        let fat_at = SECTOR;
        let first = 3 + 40000usize.div_ceil(CLUSTER) - 1; // the chain runs backwards to 3
        cut[fat_at + 2 * first..fat_at + 2 * first + 2].copy_from_slice(&0u16.to_le_bytes());
        let mut fat = Fat::open(Image(cut), n).map_err(|e| e.0).unwrap();
        assert!(read_all(&mut fat, &["image", "modem.mdt"]).is_err());
    }

    #[test]
    fn short_names_are_eight_and_three() {
        assert_eq!(&short_name("modem.b00").unwrap(), b"MODEM   B00");
        assert_eq!(&short_name("wlanmdsp.mbn").unwrap(), b"WLANMDSPMBN");
        assert_eq!(&short_name("image").unwrap(), b"IMAGE      ");
        assert!(short_name("toolongname.mbn").is_none());
    }

    #[test]
    fn the_bundle_header_matches_pack_modem_py() {
        // pack-modem.py over a 100-byte mdt and 7- and 9-byte b00 and b02:
        // python3 -c "import struct;print(...)" gives this header.
        let h = bundle_header(&[(0xffff, 100), (0, 7), (2, 9)]).unwrap();
        let mut want = b"DROSSMSS".to_vec();
        want.extend_from_slice(&1u32.to_le_bytes());
        want.extend_from_slice(&3u32.to_le_bytes());
        want.extend_from_slice(&(96u64 + 116).to_le_bytes());
        for (id, off, size) in [(0xffffu16, 96u64, 100u64), (0, 196, 7), (2, 203, 9)] {
            want.extend_from_slice(&id.to_le_bytes());
            want.extend_from_slice(&[0; 6]);
            want.extend_from_slice(&off.to_le_bytes());
            want.extend_from_slice(&size.to_le_bytes());
        }
        assert_eq!(h, want);
        assert!(bundle_header(&[(0, 7), (0xffff, 100)]).is_none(), "the mdt comes first");
        let names = bundle_parts(|n| n == "modem.b00" || n == "modem.b02");
        assert_eq!(names.iter().map(|p| p.0).collect::<Vec<_>>(), [0xffff, 0, 2]);
    }

    #[test]
    fn the_active_slot_is_the_one_boot_partition_marked_active() {
        let p = |a: u64, b: u64| alloc::vec![(String::from("boot_a"), a), (String::from("boot_b"), b)];
        assert_eq!(active_slot(&p(1 << 50, 0)), Some('a'));
        assert_eq!(active_slot(&p(0, 1 << 50 | 1 << 54)), Some('b'));
        assert_eq!(active_slot(&p(1 << 50, 1 << 50)), None);
        assert_eq!(active_slot(&p(0, 0)), None);
        let mut twice = p(1 << 50, 0);
        twice.push((String::from("boot_a"), 0));
        assert_eq!(active_slot(&twice), None, "a duplicated boot_a is refused, not resolved");
    }

    /// The 6T's own modem partition image from the 11.1.2.2 OTA:
    /// MODEM_IMG=results/oneplus-6t/firmware/extracted/11.1.2.2/modem.img
    /// MODEM_BUNDLE=results/oneplus-6t/port-20261112/wifi-inputs/modem.bundle
    #[test]
    #[ignore = "needs the 6T's OTA modem image, kept outside the tree"]
    fn the_6t_ota_modem_image_gives_the_pinned_files_and_bundle() {
        let img = std::fs::read(std::env::var("MODEM_IMG").unwrap()).unwrap();
        let want_bundle = std::fs::read(std::env::var("MODEM_BUNDLE").unwrap()).unwrap();
        // The OTA image stops after its last used sector; the volume (and the
        // phone's partition) is 30720 sectors of 4096 bytes.
        let n = 30720 * 4096;
        let mut fat = Fat::open(Image(img), n).map_err(|e| e.0).unwrap();
        let hex = |b: &[u8]| Sha256::digest(b).iter().map(|x| alloc::format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(&read_all(&mut fat, &["image", "mba.mbn"]).unwrap()), "ba3cecbd9c41857f9e9685e4aa20a251eba9f789fc8103994da8c5284029914c");
        assert_eq!(hex(&read_all(&mut fat, &["image", "wlanmdsp.mbn"]).unwrap()), "0f81800262f534dc9ef7e9d28232ce3e9619d8424f8e4747d818cabbe03dc63a");
        let names = bundle_parts(|name| fat.find(&["image", name]).is_ok());
        let mut files = Vec::new();
        for (id, name) in &names {
            files.push((*id, read_all(&mut fat, &["image", name]).unwrap()));
        }
        let mut bundle = bundle_header(&files.iter().map(|(i, f)| (*i, f.len() as u64)).collect::<Vec<_>>()).unwrap();
        for (_, f) in files {
            bundle.extend_from_slice(&f);
        }
        assert_eq!(bundle.len(), want_bundle.len());
        assert!(bundle == want_bundle, "the bundle differs from pack-modem.py's");
        assert_eq!(hex(&bundle), "8153ea29e444257a558ae7788e232a51c6575fb7e09c5f731dae1f6cbeadd40a");
    }

    /// The 6's bundle split into its parts and packed again: the same bytes.
    /// MODEM_BUNDLE_6=results/oneplus-6/port-20261111/wifi/rfsa-inputs/modem.bundle
    #[test]
    #[ignore = "needs the 6's modem bundle, kept outside the tree"]
    fn the_6s_bundle_repacks_to_itself() {
        let bundle = std::fs::read(std::env::var("MODEM_BUNDLE_6").unwrap()).unwrap();
        let count = u32::from_le_bytes(bundle[12..16].try_into().unwrap()) as usize;
        let mut parts = Vec::new();
        for i in 0..count {
            let r = &bundle[24 + 24 * i..48 + 24 * i];
            let id = u16::from_le_bytes([r[0], r[1]]);
            let at = u64::from_le_bytes(r[8..16].try_into().unwrap()) as usize;
            let n = u64::from_le_bytes(r[16..24].try_into().unwrap()) as usize;
            parts.push((id, bundle[at..at + n].to_vec()));
        }
        let mut again = bundle_header(&parts.iter().map(|(i, f)| (*i, f.len() as u64)).collect::<Vec<_>>()).unwrap();
        for (_, f) in &parts {
            again.extend_from_slice(f);
        }
        assert!(again == bundle);
        let hex: String = Sha256::digest(&again).iter().map(|x| alloc::format!("{x:02x}")).collect();
        assert_eq!(hex, "e96f3260ec28ded485b806bc6cfd4f55427c54b6c4acdbc98819c7d62d73a98c");
    }
}
