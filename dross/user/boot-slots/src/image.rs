//! The booted image's paged members (dross_rt::protocol::boot_image), for boot-image: where each is in the image
//! file, and where the file's bytes are on its volume.
use alloc::{string::String, vec::Vec};

/// A run of the image file on its volume: `file` bytes into the file are `volume` bytes into the volume, for `bytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub file: u64,
    pub volume: u64,
    pub bytes: u64,
}

/// A file's runs from its clusters' extents (volume offset, bytes), in file order: neighbours joined.
pub fn runs(extents: impl IntoIterator<Item = (u64, u64)>) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut file = 0;
    for (volume, bytes) in extents {
        match runs.last_mut() {
            Some(last) if last.volume + last.bytes == volume => last.bytes += bytes,
            _ => runs.push(Run { file, volume, bytes }),
        }
        file += bytes;
    }
    runs
}

/// Where `bytes` at `at` in the file are on the volume, as (volume offset, bytes) pieces. None past the file's end.
pub fn locate(runs: &[Run], at: u64, bytes: u64) -> Option<Vec<(u64, u64)>> {
    let mut pieces = Vec::new();
    let (mut at, end) = (at, at.checked_add(bytes)?);
    let mut index = runs.partition_point(|run| run.file + run.bytes <= at);
    while at < end {
        let run = runs.get(index)?;
        let into = at - run.file;
        let take = (run.bytes - into).min(end - at);
        pieces.push((run.volume + into, take));
        at += take;
        index += 1;
    }
    Some(pieces)
}

/// A member of the image's archive: its name with the prefix taken off, where its bytes start in the file, how many.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

pub const HEADER: u64 = 512;

/// The regular files of a ustar archive `size` bytes long whose names start with `prefix`, read one 512-byte header
/// at a time with `read(at, header)` and none of the files' bytes. Stops at the end-of-archive block, the archive's
/// end, or a header that isn't one.
pub fn members<E>(
    size: u64,
    prefix: &str,
    mut read: impl FnMut(u64, &mut [u8; HEADER as usize]) -> Result<(), E>,
) -> Result<Vec<Member>, E> {
    let mut found = Vec::new();
    let mut at = 0;
    let mut header = [0u8; HEADER as usize];
    while at + HEADER <= size {
        read(at, &mut header)?;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let field = |range: core::ops::Range<usize>| {
            let bytes = &header[range];
            &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
        };
        let Some(bytes) = core::str::from_utf8(field(124..136)).ok().and_then(|s| u64::from_str_radix(s.trim(), 8).ok())
        else {
            break;
        };
        let mut name = String::from_utf8_lossy(field(0..100)).into_owned();
        if &header[257..262] == b"ustar" && !field(345..500).is_empty() {
            name = alloc::format!("{}/{name}", String::from_utf8_lossy(field(345..500)));
        }
        let body = at + HEADER;
        if body.checked_add(bytes).is_none_or(|end| end > size) {
            break;
        }
        if matches!(header[156], b'0' | 0)
            && let Some(rest) = name.strip_prefix(prefix)
            && !rest.is_empty()
        {
            found.push(Member { name: String::from(rest), offset: body, size: bytes });
        }
        at = body + bytes.next_multiple_of(HEADER);
    }
    Ok(found)
}

/// The window a fault at `offset` of a member `size` bytes long is answered with: `readahead` bytes (a power of two,
/// at most a pager cluster) aligned to themselves, so inside the cluster, and cut at the member's last page. Returns
/// (start, length), both whole pages.
pub fn window(offset: u64, size: u64, readahead: u64) -> (u64, u64) {
    let start = offset & !(readahead - 1);
    let end = (start + readahead).min(size.next_multiple_of(4096).max(4096));
    (start, end.saturating_sub(start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{formatted, image};
    use crate::{BlockDevice, read_bytes};
    use fatfs::{Read, Write};
    use std::vec::Vec as StdVec;

    /// A ustar archive of `files`, as Python's tarfile writes one, with the end-of-archive blocks.
    fn tar(files: &[(&str, &[u8])]) -> StdVec<u8> {
        let mut out = StdVec::new();
        for (name, data) in files {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[100..107].copy_from_slice(b"0000644");
            header[124..135].copy_from_slice(std::format!("{:011o}", data.len()).as_bytes());
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            header[148..156].copy_from_slice(b"        ");
            let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
            header[148..155].copy_from_slice(std::format!("{sum:06o}\0").as_bytes());
            out.extend_from_slice(&header);
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(512), 0);
        }
        out.resize(out.len() + 1024, 0);
        out
    }

    #[test]
    fn paged_members_and_their_windows() {
        let kernel = image(3000, 1);
        let font = image(70_000, 2);
        let archive = tar(&[("kernel", &kernel), ("bundle", &[7; 600]), ("paged/fonts/A.ttf", &font), ("paged/", &[])]);
        let mut reads = 0;
        let found = members(archive.len() as u64, "paged/", |at, header| {
            reads += 1;
            header.copy_from_slice(&archive[at as usize..at as usize + 512]);
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "fonts/A.ttf");
        let at = found[0].offset as usize;
        assert_eq!(&archive[at..at + font.len()], &font[..]);
        assert_eq!(found[0].size, font.len() as u64);
        // Only the headers are read: four members and the end block.
        assert_eq!(reads, 5);
        // A fault in the second 64 KiB of a 70,000-byte file gets its last two pages.
        assert_eq!(window(65_536 + 4096, 70_000, 65_536), (65_536, 8192));
        assert_eq!(window(4096 * 3, 70_000, 4096), (12_288, 4096));
        assert_eq!(window(5 << 20, 64 << 20, 1 << 20), (5 << 20, 1 << 20));
    }

    /// A file split across the volume reads back from its runs, as boot-image reads a fault's window.
    #[test]
    fn runs_locate_a_fragmented_file() {
        let mut ram = formatted(70000);
        let data = image(300_000, 9);
        let runs = {
            let fs = crate::open(&mut ram).unwrap();
            let root = fs.root_dir();
            // Written a piece at a time alternately with another file, so that their clusters interleave.
            let mut file = root.create_file("c").unwrap();
            let mut other = root.create_file("d").unwrap();
            for piece in data.chunks(50_000) {
                file.write_all(piece).unwrap();
                other.write_all(&image(10_000, 3)).unwrap();
            }
            drop((file, other));
            let mut file = root.open_file("c").unwrap();
            let mut back = std::vec![0u8; data.len()];
            file.read_exact(&mut back).unwrap();
            assert_eq!(back, data);
            let extents: StdVec<(u64, u64)> =
                file.extents().map(|e| e.map(|e| (e.offset, u64::from(e.size))).unwrap()).collect();
            runs(extents)
        };
        assert!(runs.len() > 1, "the file should be in more than one run: {runs:?}");
        assert_eq!(runs.iter().map(|r| r.bytes).sum::<u64>(), data.len() as u64);
        for (at, bytes) in [(0u64, 512u64), (12_288, 65_536), (20_000, 4096), (299_000, 1000)] {
            let mut got = std::vec![0u8; bytes as usize];
            let mut done = 0;
            for (volume, length) in locate(&runs, at, bytes).unwrap() {
                read_bytes(&mut ram, volume, &mut got[done..done + length as usize]).unwrap();
                done += length as usize;
            }
            assert_eq!(&got[..], &data[at as usize..(at + bytes) as usize]);
        }
        assert_eq!(locate(&runs, 299_000, 2000), None);
        let _ = ram.blocks();
    }
}
