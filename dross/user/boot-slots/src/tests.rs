use super::*;
use std::vec::Vec as StdVec;

const BLOCK: usize = 4096;

/// A partition in memory with 4 KiB blocks like hallow's SSD. Any access past its end panics: the Disk layer must
/// never ask for one.
pub(crate) struct Ram {
    data: StdVec<u8>,
    most: u32,
    writes: usize,
}

impl BlockDevice for Ram {
    type Error = ();
    fn block_bytes(&self) -> usize {
        BLOCK
    }
    fn blocks(&self) -> u64 {
        (self.data.len() / BLOCK) as u64
    }
    fn most_blocks(&self) -> u32 {
        self.most
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> core::result::Result<(), ()> {
        assert!(buf.len() % BLOCK == 0 && buf.len() / BLOCK <= self.most as usize);
        let at = lba as usize * BLOCK;
        assert!(at + buf.len() <= self.data.len(), "read past the partition");
        buf.copy_from_slice(&self.data[at..at + buf.len()]);
        Ok(())
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> core::result::Result<(), ()> {
        assert!(buf.len() % BLOCK == 0 && buf.len() / BLOCK <= self.most as usize);
        let at = lba as usize * BLOCK;
        assert!(at + buf.len() <= self.data.len(), "write past the partition");
        self.data[at..at + buf.len()].copy_from_slice(buf);
        self.writes += 1;
        Ok(())
    }
    fn flush(&mut self) -> core::result::Result<(), ()> {
        Ok(())
    }
}

pub(crate) fn formatted(blocks: usize) -> Ram {
    let mut disk = Disk::new(Ram { data: vec![0; blocks * BLOCK], most: 256, writes: 0 });
    fatfs::format_volume(&mut disk, fatfs::FormatVolumeOptions::new().bytes_per_sector(BLOCK as u16).fat_type(fatfs::FatType::Fat32))
        .unwrap();
    disk.into_inner()
}

pub(crate) fn image(size: usize, seed: u8) -> StdVec<u8> {
    (0..size).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

pub(crate) fn sha(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn feed(data: &[u8]) -> impl FnMut(&mut [u8]) -> Outcome<usize> + '_ {
    let mut at = 0;
    move |buf: &mut [u8]| {
        let n = buf.len().min(data.len() - at);
        buf[..n].copy_from_slice(&data[at..at + n]);
        at += n;
        Ok(n)
    }
}

pub(crate) fn contents<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str) -> StdVec<u8> {
    let mut file = fs.root_dir().open_file(path).unwrap();
    let mut out = StdVec::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

#[test]
fn install_twice_keeps_the_previous_image() {
    let fs = open(formatted(70000)).unwrap();
    let first = image(3_000_000, 1);
    let second = image(5_123_457, 2);
    let s = install(&fs, first.len() as u64, sha(&first), &mut feed(&first), false).unwrap();
    assert_eq!((s.boot, s.previous, s.next, s.trial), (Some(first.len() as u64), None, None, false));
    assert_eq!(s.boot_sha256.as_deref(), Some(hex(&sha(&first)).as_str()));
    let s = install(&fs, second.len() as u64, sha(&second), &mut feed(&second), false).unwrap();
    assert_eq!((s.boot, s.previous), (Some(second.len() as u64), Some(first.len() as u64)));
    assert_eq!(s.previous_sha256.as_deref(), Some(hex(&sha(&first)).as_str()));
    assert_eq!(contents(&fs, BOOT), second);
    assert_eq!(contents(&fs, PREVIOUS), first);
}

#[test]
fn a_bad_copy_changes_nothing() {
    let fs = open(formatted(70000)).unwrap();
    let good = image(1_000_000, 3);
    install(&fs, good.len() as u64, sha(&good), &mut feed(&good), false).unwrap();
    let other = image(800_000, 4);
    // Wrong hash, short source, and an image larger than the free space.
    assert!(install(&fs, other.len() as u64, sha(&good), &mut feed(&other), false).is_err());
    assert!(install(&fs, other.len() as u64 + 10, sha(&other), &mut feed(&other), false).is_err());
    let huge = 400_000_000u64;
    assert!(install(&fs, huge, [0; 32], &mut |buf: &mut [u8]| { buf.fill(7); Ok(buf.len()) }, false).is_err());
    let s = status(&fs);
    assert_eq!((s.boot, s.previous, s.next), (Some(good.len() as u64), None, None));
    assert_eq!(contents(&fs, BOOT), good);
}

#[test]
fn trial_confirm_and_revert() {
    let fs = open(formatted(70000)).unwrap();
    let old = image(2_000_000, 5);
    let new = image(2_500_000, 6);
    install(&fs, old.len() as u64, sha(&old), &mut feed(&old), false).unwrap();
    assert!(install(&fs, new.len() as u64, sha(&new), &mut feed(&new), true).unwrap().trial);
    assert!(!confirm(&fs).unwrap().trial);
    // Another trial that fails: revert puts the old image back and keeps the failed one.
    let bad = image(1_500_000, 7);
    install(&fs, bad.len() as u64, sha(&bad), &mut feed(&bad), true).unwrap();
    let s = revert(&fs).unwrap();
    assert_eq!((s.trial, s.boot), (false, Some(new.len() as u64)));
    assert_eq!(s.boot_sha256.as_deref(), Some(hex(&sha(&new)).as_str()));
    assert_eq!(contents(&fs, BOOT), new);
    assert_eq!(contents(&fs, FAILED), bad);
}

#[test]
fn the_trial_marker_is_an_environment_block_naming_each_install() {
    let fs = open(formatted(70000)).unwrap();
    let old = image(200_000, 10);
    let new = image(300_000, 11);
    install(&fs, old.len() as u64, sha(&old), &mut feed(&old), false).unwrap();
    let first = install(&fs, new.len() as u64, sha(&new), &mut feed(&new), true).unwrap();
    let marker = contents(&fs, TRIAL);
    // GRUB's own block: the signature line, then `#` to 1024 bytes; load_env reads `dross_trial` from it.
    assert_eq!(marker.len(), TRIAL_BYTES);
    assert!(marker.starts_with(b"# GRUB Environment Block\n") && marker.ends_with(b"#"));
    let id = format!("{}-2", hex(&sha(&new)));
    assert!(std::str::from_utf8(&marker).unwrap().contains(&format!("\ndross_trial={id}\n")));
    assert_eq!(first.trial_id.as_deref(), Some(id.as_str()));
    // It failed and was put back; the same image installed again is another trial, with another name.
    revert(&fs).unwrap();
    let again = install(&fs, new.len() as u64, sha(&new), &mut feed(&new), true).unwrap();
    assert_eq!(again.trial_id, Some(format!("{}-3", hex(&sha(&new)))));
    // Confirmed: no marker, and the count stays.
    let s = confirm(&fs).unwrap();
    assert_eq!((s.trial, s.trial_id), (false, None));
    let text = String::from_utf8(contents(&fs, RECORD)).unwrap();
    assert!(text.contains("\"installs\": 3,"), "{text}");
    assert_eq!(record_number(&text, "installs"), Some(3));
}

#[test]
fn rollback_marker_needs_a_previous_image() {
    let fs = open(formatted(70000)).unwrap();
    let one = image(100_000, 8);
    install(&fs, one.len() as u64, sha(&one), &mut feed(&one), false).unwrap();
    assert!(rollback(&fs).is_err());
    install(&fs, one.len() as u64, sha(&one), &mut feed(&one), false).unwrap();
    assert!(rollback(&fs).unwrap().rollback);
    assert!(!clear(&fs).unwrap().rollback);
}

#[test]
fn writes_past_the_partition_are_refused_before_the_device() {
    let mut disk = Disk::new(Ram { data: vec![0; 16 * BLOCK], most: 4, writes: 0 });
    disk.seek(SeekFrom::Start(15 * BLOCK as u64 + 100)).unwrap();
    assert!(matches!(disk.write(&[1u8; BLOCK]), Err(DiskError::OutOfRange)));
    assert!(disk.seek(SeekFrom::Start(16 * BLOCK as u64 + 1)).is_err());
    assert_eq!(disk.into_inner().writes, 0);
}

#[test]
fn unaligned_reads_and_writes_match_a_byte_model() {
    let mut model = vec![0u8; 64 * BLOCK];
    let mut disk = Disk::new(Ram { data: vec![0; 64 * BLOCK], most: 3, writes: 0 });
    let mut seed = 12345u32;
    for _ in 0..300 {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        let at = (seed as usize >> 4) % (60 * BLOCK);
        let len = 1 + (seed as usize >> 9) % (3 * BLOCK);
        let data: StdVec<u8> = (0..len).map(|i| (i as u32 ^ seed) as u8).collect();
        disk.seek(SeekFrom::Start(at as u64)).unwrap();
        assert_eq!(disk.write(&data).unwrap(), len);
        model[at..at + len].copy_from_slice(&data);
        let back_at = (seed as usize >> 2) % (60 * BLOCK);
        let back_len = 1 + (seed as usize >> 11) % (4 * BLOCK);
        let mut back = vec![0u8; back_len];
        disk.seek(SeekFrom::Start(back_at as u64)).unwrap();
        assert_eq!(disk.read(&mut back).unwrap(), back_len);
        assert_eq!(back, model[back_at..back_at + back_len]);
    }
}

#[test]
fn check_write_leaves_the_slots_alone() {
    let fs = open(formatted(70000)).unwrap();
    let one = image(300_000, 9);
    install(&fs, one.len() as u64, sha(&one), &mut feed(&one), false).unwrap();
    let before = status(&fs);
    assert_eq!(check_write(&fs).unwrap(), before);
    assert_eq!(contents(&fs, BOOT), one);
}

#[test]
fn sleep_requires_a_boot_image_and_no_unfinished_slot_change() {
    let fs = open(formatted(70000)).unwrap();
    assert!(!settled_for_sleep(&fs));
    let good = image(8192, 123);
    install(&fs, good.len() as u64, sha(&good), &mut feed(&good), false).unwrap();
    assert!(settled_for_sleep(&fs));
    for path in [TRIAL, ROLLBACK, NEXT] {
        fs.root_dir().create_file(path).unwrap();
        assert!(!settled_for_sleep(&fs), "{path}");
        fs.root_dir().remove(path).unwrap();
        assert!(settled_for_sleep(&fs));
    }
}
