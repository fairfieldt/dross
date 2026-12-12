//! filedisk's library over real filesystem images: tests/fixtures/xp.img.gz is one disk with an MBR, an NTFS C: at
//! sector 63 as XP leaves it, and in an extended partition a FAT32 volume and a second NTFS volume whose image is in
//! 1400 pieces. tools/make-fixtures.py made it (mkntfs and libntfs-3g, mtools) and wrote manifest.txt: where each
//! good file's bytes are, and each refusal case as patches to the disk with the refusal expected.
//!
//! For each good file: the map is the clusters the filesystem tools said, reading through it gives the file's
//! contents, and writing a new pattern through it changes those clusters and no other byte of the disk.
//! For each case: the patched disk is refused for the reason expected (or served, for cases that must be).
//! Then random and truncated metadata: never a panic, never a read loop without end, and never an extent outside the
//! partition.
use filedisk::io::{Lower, read_through, write_through};
use filedisk::{COPY_LIMIT, Config, Disk, Found, Refusal, Refused, SECTOR, locate, locate_copy};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// The 512 bytes at file offset `at` of a file tagged `tag`: what make-fixtures.py's `pattern` wrote.
fn pattern(tag: &str, size: u64) -> Vec<u8> {
    assert_eq!(tag.len(), 6);
    let mut out = Vec::with_capacity(size as usize + SECTOR);
    let mut at = 0u64;
    while at < size {
        out.extend_from_slice(format!("{tag}{at:09x}\n").as_bytes());
        out.extend(std::iter::repeat_n(tag.as_bytes()[0], 495));
        out.push(b'\n');
        at += SECTOR as u64;
    }
    out.truncate(size as usize);
    out
}

struct Good {
    pin: Option<u32>,
    path: String,
    partition: u32,
    tag: String,
    size: u64,
    listed: bool,
    ranges: Vec<(u64, u64)>,
}

struct Case {
    name: String,
    pin: Option<u32>,
    path: String,
    expect: String,
    patches: Vec<(u64, Vec<u8>)>,
}

struct Fixture {
    disk: Vec<u8>,
    good: Vec<Good>,
    cases: Vec<Case>,
    oracle: BTreeMap<String, bool>,
}

fn pin(field: &str) -> Option<u32> {
    (field != "-").then(|| field.parse().unwrap())
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

/// The gzip member's deflate stream, its CRC-32 and size checked.
fn gunzip(gz: &[u8]) -> Vec<u8> {
    assert_eq!(&gz[..3], [0x1f, 0x8b, 8], "not gzip");
    let flags = gz[3];
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16::from_le_bytes([gz[at], gz[at + 1]]) as usize;
    }
    for bit in [8, 16] {
        if flags & bit != 0 {
            at += gz[at..].iter().position(|&b| b == 0).unwrap() + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(&gz[at..gz.len() - 8], 1 << 30).expect("inflate");
    let tail = &gz[gz.len() - 8..];
    assert_eq!(u32::from_le_bytes(tail[4..].try_into().unwrap()), out.len() as u32);
    let mut crc = !0u32;
    for &byte in &out {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    assert_eq!(u32::from_le_bytes(tail[..4].try_into().unwrap()), !crc, "gzip CRC");
    out
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let manifest = std::fs::read_to_string(format!("{FIXTURES}/manifest.txt")).unwrap();
        let mut fixture = Fixture { disk: Vec::new(), good: Vec::new(), cases: Vec::new(), oracle: BTreeMap::new() };
        for line in manifest.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let f: Vec<&str> = line.split(' ').collect();
            match f[0] {
                "disk" => {
                    let disk = gunzip(&std::fs::read(format!("{FIXTURES}/{}", f[1])).unwrap());
                    assert_eq!(disk.len() as u64, f[2].parse::<u64>().unwrap() * SECTOR as u64);
                    let sum: String = Sha256::digest(&disk).iter().map(|b| format!("{b:02x}")).collect();
                    assert_eq!(sum, f[3], "the disk is not the one the manifest describes");
                    fixture.disk = disk;
                }
                "file" => fixture.good.push(Good {
                    pin: pin(f[1]),
                    path: f[2].replace("%20", " "),
                    partition: f[3].parse().unwrap(),
                    tag: f[4].into(),
                    size: f[5].parse().unwrap(),
                    listed: f[6] == "1",
                    ranges: f[7]
                        .split(',')
                        .map(|r| {
                            let (start, length) = r.split_once('+').unwrap();
                            (start.parse().unwrap(), length.parse().unwrap())
                        })
                        .collect(),
                }),
                "case" => fixture.cases.push(Case {
                    name: f[1].into(),
                    pin: pin(f[2]),
                    path: f[3].replace("%20", " "),
                    expect: f[4].into(),
                    patches: if f[5] == "-" {
                        Vec::new()
                    } else {
                        f[5].split(',')
                            .map(|p| {
                                let (at, bytes) = p.split_once(':').unwrap();
                                (at.parse().unwrap(), unhex(bytes))
                            })
                            .collect()
                    },
                }),
                "oracle" => {
                    fixture.oracle.insert(f[1].into(), f[2] == "accepts");
                }
                other => panic!("manifest: unknown line {other}"),
            }
        }
        assert!(!fixture.disk.is_empty() && fixture.good.len() >= 8 && fixture.cases.len() >= 60);
        fixture
    })
}

/// A disk in memory, counting what is read: also the disk below, for reads and writes through the map.
struct Memory<'a> {
    bytes: std::borrow::Cow<'a, [u8]>,
    reads: u64,
}

impl<'a> Memory<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Memory { bytes: bytes.into(), reads: 0 }
    }
}

impl Disk for Memory<'_> {
    fn sectors(&self) -> u64 {
        (self.bytes.len() / SECTOR) as u64
    }
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), Refusal> {
        let at = sector as usize * SECTOR;
        assert!(buf.len().is_multiple_of(SECTOR) && at + buf.len() <= self.bytes.len(), "the library read outside the disk");
        buf.copy_from_slice(&self.bytes[at..at + buf.len()]);
        self.reads += 1;
        Ok(())
    }
}

impl Lower for Memory<'_> {
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), i64> {
        Disk::read(self, sector, buf).map_err(|_| -5)
    }
    fn write(&mut self, sector: u64, buf: &[u8]) -> Result<(), i64> {
        let at = sector as usize * SECTOR;
        assert!(at + buf.len() <= self.bytes.len(), "a write outside the disk");
        self.bytes.to_mut()[at..at + buf.len()].copy_from_slice(buf);
        Ok(())
    }
}

/// Disk-contiguous neighbours joined: how the manifest and the map both say where a file is.
fn joined(ranges: impl IntoIterator<Item = (u64, u64)>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (start, length) in ranges {
        match out.last_mut() {
            Some(last) if last.0 + last.1 == start => last.1 += length,
            _ => out.push((start, length)),
        }
    }
    out
}

fn extents(found: &Found) -> Vec<(u64, u64)> {
    joined(found.map.extents().iter().map(|e| (e.disk, e.length)))
}

/// The whole file through the map, in requests of `sectors` sectors.
fn read_all(found: &Found, disk: &mut Memory, sectors: u64) -> Vec<u8> {
    let mut out = vec![0u8; found.map.size() as usize];
    for (i, chunk) in out.chunks_mut(sectors as usize * SECTOR).enumerate() {
        read_through(&found.map, disk, i as u64 * sectors, chunk).unwrap();
    }
    out
}

fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    a.iter().zip(b).position(|(x, y)| x != y).or((a.len() != b.len()).then_some(a.len().min(b.len())))
}

#[test]
fn good_files_map_to_their_clusters_and_writes_stay_inside_them() {
    let fixture = fixture();
    for good in &fixture.good {
        let config = Config { path: &good.path, partition: good.pin };
        let mut disk = Memory::new(&fixture.disk);
        let mut notes = Vec::new();
        let found = locate(&mut disk, &config, &mut notes).unwrap_or_else(|e| panic!("{}: {e}", good.path));
        println!("{} (pin {:?}): partition {} {:?}, {} bytes, {} pieces, {} extents, attribute list {}, {} reads; {}",
            good.path, good.pin, found.partition.number, found.filesystem, found.map.size(), found.fragments,
            found.map.extents().len(), found.attribute_list, disk.reads, notes.join("; "));
        assert_eq!(found.partition.number, good.partition, "{}", good.path);
        assert_eq!(found.map.size(), good.size, "{}", good.path);
        assert_eq!(found.attribute_list, good.listed, "{}", good.path);
        assert_eq!(extents(&found), joined(good.ranges.iter().copied()), "{}: not the clusters the tools said", good.path);

        // Reads, in requests of several sizes, give the file's contents.
        let want = pattern(&good.tag, good.size);
        for sectors in [1, 7, 128, 2048] {
            assert!(read_all(&found, &mut disk, sectors) == want, "{}: contents read in {sectors}-sector requests", good.path);
        }

        // A new pattern written in uneven requests changes the file's bytes and nothing else on the disk.
        let new = pattern("WRITE9", good.size);
        let (mut lba, sectors) = (0u64, good.size / SECTOR as u64);
        for n in [1u64, 3, 8, 13, 300, 2].iter().cycle() {
            if lba == sectors {
                break;
            }
            let n = (*n).min(sectors - lba);
            write_through(&found.map, &mut disk, lba, &new[(lba as usize) * SECTOR..((lba + n) as usize) * SECTOR]).unwrap();
            lba += n;
        }
        let mut expected = fixture.disk.clone();
        let mut file = 0usize;
        for &(start, length) in &good.ranges {
            let length = (length as usize).min(new.len() - file);
            expected[start as usize..start as usize + length].copy_from_slice(&new[file..file + length]);
            file += length;
        }
        assert_eq!(file, new.len());
        if let Some(at) = first_difference(&disk.bytes, &expected) {
            panic!("{}: after the write, disk byte {at} is {:#04x}, expected {:#04x} (was {:#04x})", good.path,
                disk.bytes[at], expected[at], fixture.disk[at]);
        }

        // The volume is as it was (no metadata written): found again, the same map, now reading the new pattern.
        let again = locate(&mut disk, &config, &mut Vec::new()).unwrap();
        assert_eq!(again.map, found.map);
        assert!(read_all(&again, &mut disk, 64) == new);

        // Past the end of the file: refused and nothing written.
        let before = disk.bytes.clone();
        let end = good.size / SECTOR as u64;
        assert!(write_through(&found.map, &mut disk, end, &[0xAA; SECTOR]).is_err());
        assert!(write_through(&found.map, &mut disk, end - 1, &[0xAA; 2 * SECTOR]).is_err());
        assert!(disk.bytes == before);
    }
}

#[test]
fn a_copy_takes_any_size_to_its_limit_and_reads_to_its_last_sector() {
    let fixture = fixture();
    for (path, tag) in [("/dross/odd.img", "ODDODD"), ("/fatdross/odd.img", "FATODD")] {
        let mut disk = Memory::new(&fixture.disk);
        let found = locate_copy(&mut disk, &Config { path, partition: None }, &mut Vec::new()).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!((found.size, found.map.size()), (5000, 5120), "{path}");
        let contents = read_all(&found, &mut disk, 3);
        assert!(contents[..5000] == pattern(tag, 5000)[..], "{path}: contents");
        let refused = locate(&mut disk, &Config { path, partition: None }, &mut Vec::new()).map(|_| ()).unwrap_err();
        assert_eq!(refused.refusal, Refusal::NotWholeBlocks { size: 5000 }, "{path}: still no image");
    }
    let mut disk = Memory::new(&fixture.disk);
    let found = locate_copy(&mut disk, &Config { path: "/dross/data.img", partition: None }, &mut Vec::new()).unwrap();
    assert_eq!((found.size, found.map.size()), (COPY_LIMIT, COPY_LIMIT));
    let refused = locate_copy(&mut disk, &Config { path: "/dross/frag.img", partition: None }, &mut Vec::new()).map(|_| ()).unwrap_err();
    assert_eq!(refused.refusal, Refusal::CopySize { size: 1_433_600, limit: COPY_LIMIT });
    let refused = locate_copy(&mut disk, &Config { path: "/dross/small.img", partition: None }, &mut Vec::new()).map(|_| ()).unwrap_err();
    assert_eq!(refused.refusal, Refusal::Resident, "a file in its MFT record has no clusters to read");
}

/// The variant's name, as the manifest names refusals.
fn variant(refusal: &Refusal) -> String {
    format!("{refusal:?}").chars().take_while(|c| c.is_alphanumeric()).collect()
}

#[test]
fn every_refusal_case_is_refused_for_its_reason() {
    let fixture = fixture();
    let mut seen = BTreeSet::new();
    let mut failures = Vec::new();
    for case in &fixture.cases {
        let mut bytes = fixture.disk.clone();
        for (at, patch) in &case.patches {
            bytes[*at as usize..*at as usize + patch.len()].copy_from_slice(patch);
        }
        let mut disk = Memory::new(&bytes);
        let result = locate(&mut disk, &Config { path: &case.path, partition: case.pin }, &mut Vec::new());
        let got = match &result {
            Ok(found) => {
                let tag = case.expect.strip_prefix("ok:").unwrap_or("??????");
                let good = read_all(found, &mut disk, 256) == pattern(tag, found.map.size());
                format!("ok:{}", if good { tag } else { "wrong contents" })
            }
            Err(Refused { refusal, .. }) => variant(refusal),
        };
        match &result {
            Ok(_) => println!("{:28} served", case.name),
            Err(refused) => println!("{:28} {refused}", case.name),
        }
        if got != case.expect {
            failures.push(format!("{}: expected {}, got {got} ({:?})", case.name, case.expect, result.as_ref().err()));
        }
        if let Some(&accepts) = fixture.oracle.get(&case.name) {
            assert_eq!(accepts, case.expect.starts_with("ok:"), "{}: the manifest disagrees with ntfs-3g", case.name);
        }
        seen.insert(case.expect.clone());
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n"));
    assert_eq!(fixture.oracle.get("ntfs-good"), Some(&true));
    println!("{} cases, {} outcomes: {:?}", fixture.cases.len(), seen.len(), seen);
}

/// xorshift64*: the same sequence every run.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The base disk with some sectors replaced and its end possibly cut, reading at most `budget` bytes.
struct Mutated<'a> {
    base: &'a [u8],
    patched: BTreeMap<u64, [u8; SECTOR]>,
    sectors: u64,
    read: u64,
    budget: u64,
    touched: BTreeSet<u64>,
}

impl Disk for Mutated<'_> {
    fn sectors(&self) -> u64 {
        self.sectors
    }
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), Refusal> {
        let count = (buf.len() / SECTOR) as u64;
        assert!(buf.len().is_multiple_of(SECTOR) && sector + count <= self.sectors, "the library read outside the disk");
        self.read += buf.len() as u64;
        assert!(self.read <= self.budget, "{} bytes read: no end to the reading", self.read);
        for (i, out) in buf.chunks_mut(SECTOR).enumerate() {
            let s = sector + i as u64;
            self.touched.insert(s);
            match self.patched.get(&s) {
                Some(p) => out.copy_from_slice(p),
                None => out.copy_from_slice(&self.base[s as usize * SECTOR..][..SECTOR]),
            }
        }
        Ok(())
    }
}

#[test]
fn random_and_truncated_metadata_never_panic_loop_or_map_outside_the_partition() {
    let fixture = fixture();
    let base = &fixture.disk;
    let total = (base.len() / SECTOR) as u64;
    let iterations: u64 = std::env::var("FILEDISK_FUZZ").ok().and_then(|n| n.parse().ok()).unwrap_or(1500);
    // The configurations fuzzed, and the sectors each reads on the good disk: the metadata to damage.
    let configs: Vec<Config> = fixture.good.iter().map(|g| Config { path: &g.path, partition: g.pin }).collect();
    let mut metadata = Vec::new();
    let mut most = 0;
    for config in &configs {
        let mut disk = Mutated { base, patched: BTreeMap::new(), sectors: total, read: 0, budget: u64::MAX, touched: BTreeSet::new() };
        locate(&mut disk, config, &mut Vec::new()).unwrap();
        most = most.max(disk.read);
        metadata.push(disk.touched.into_iter().collect::<Vec<_>>());
    }
    let budget = most * 64;
    let mut random = Random(0x0f11_ed15_c0de_1234);
    let (mut served, mut refused) = (0u64, BTreeMap::<String, u64>::new());
    for iteration in 0..iterations {
        let which = random.below(configs.len() as u64) as usize;
        let read = &metadata[which];
        let mut disk = Mutated { base, patched: BTreeMap::new(), sectors: total, read: 0, budget, touched: BTreeSet::new() };
        // Damage: a few metadata sectors, by bytes, words or whole sectors; sometimes the disk is cut short.
        for _ in 0..1 + random.below(4) {
            let sector = read[random.below(read.len() as u64) as usize];
            let mut bytes: [u8; SECTOR] = disk.patched.get(&sector).copied()
                .unwrap_or_else(|| base[sector as usize * SECTOR..][..SECTOR].try_into().unwrap());
            match random.below(6) {
                0 => bytes.iter_mut().for_each(|b| *b = random.next() as u8),
                1 => bytes = [0; SECTOR],
                2 => bytes[random.below(SECTOR as u64) as usize] ^= 1 << random.below(8),
                3 => {
                    let at = random.below(SECTOR as u64 - 8) as usize;
                    let value = [0u64, u64::MAX, 0x7fff_ffff_ffff_ffff, 1, random.next()][random.below(5) as usize];
                    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes()[..8]);
                }
                4 => {
                    let at = random.below(SECTOR as u64 - 2) as usize;
                    bytes[at..at + 2].copy_from_slice(&(random.next() as u16).to_le_bytes());
                }
                _ => {
                    for _ in 0..8 {
                        bytes[random.below(SECTOR as u64) as usize] = random.next() as u8;
                    }
                }
            }
            disk.patched.insert(sector, bytes);
        }
        if random.below(8) == 0 {
            disk.sectors = random.below(total + 1);
        }
        let result = locate(&mut disk, &configs[which], &mut Vec::new());
        match result {
            Ok(found) => {
                served += 1;
                let partition = found.partition.first * SECTOR as u64..(found.partition.first + found.partition.sectors) * SECTOR as u64;
                assert!(partition.end <= disk.sectors * SECTOR as u64, "iteration {iteration}: partition past the disk");
                let mut file = 0;
                for e in found.map.extents() {
                    assert!(e.disk >= partition.start && e.disk + e.length <= partition.end,
                        "iteration {iteration}: extent {e:?} outside partition {partition:?}");
                    assert_eq!(e.file, file);
                    file += e.length;
                }
                assert_eq!(file, found.map.size());
                assert!(found.map.size() % 4096 == 0);
            }
            Err(e) => *refused.entry(variant(&e.refusal)).or_default() += 1,
        }
    }
    println!("{iterations} damaged disks: {served} still served (damage outside what decides), refused: {refused:?}; budget {budget} bytes");
    assert!(refused.len() >= 8, "the damage should reach many checks");
}

#[test]
fn a_disk_cut_anywhere_is_refused_or_served_inside_itself() {
    let fixture = fixture();
    let total = (fixture.disk.len() / SECTOR) as u64;
    for good in fixture.good.iter().take(4) {
        for cut in (0..total).step_by(997).chain([0, 1, 62, 63, 64, total - 1]) {
            let mut disk = Memory::new(&fixture.disk[..cut as usize * SECTOR]);
            if let Ok(found) = locate(&mut disk, &Config { path: &good.path, partition: good.pin }, &mut Vec::new()) {
                assert!(found.map.extents().iter().all(|e| e.disk + e.length <= cut * SECTOR as u64));
            }
        }
    }
}
