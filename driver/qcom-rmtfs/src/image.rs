//! Bounded volatile images. No media I/O, physical address or capability.
use crate::{
    Error, Result,
    plan::{IMAGE_LIMIT, SECTOR},
    wire::Path,
};
use alloc::vec::Vec;
struct Image {
    baseline: Vec<u8>,
    overlay: Vec<u8>,
    valid: Vec<u8>,
}
pub struct Images {
    images: [Image; 4],
}
impl Drop for Image {
    fn drop(&mut self) {
        for bytes in [&mut self.baseline, &mut self.overlay, &mut self.valid] {
            for b in bytes.iter_mut() {
                unsafe { core::ptr::write_volatile(b, 0) };
            }
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
}
impl Images {
    pub fn new(baselines: [Vec<u8>; 4]) -> Result<Self> {
        // Every incoming baseline immediately belongs to a scrubbing owner,
        // including a later allocation failure while constructing this array.
        let mut images = baselines.map(|baseline| Image { baseline, overlay: Vec::new(), valid: Vec::new() });
        for image in &mut images {
            if image.baseline.is_empty() || image.baseline.len() > IMAGE_LIMIT {
                return Err(Error::Bounds);
            }
            image.overlay.try_reserve_exact(IMAGE_LIMIT).map_err(|_| Error::NoMemory)?;
            image.overlay.resize(IMAGE_LIMIT, 0);
            image.valid.try_reserve_exact(IMAGE_LIMIT / SECTOR).map_err(|_| Error::NoMemory)?;
            image.valid.resize(IMAGE_LIMIT / SECTOR, 0);
        }
        Ok(Self { images })
    }
    /// For a handoff: each image's baseline, then its written sectors as runs (start sector, count, bytes).
    pub fn save(&self, w: &mut wcn3990::save::Writer) {
        for image in &self.images {
            w.bytes(&image.baseline);
            let mut runs = alloc::vec::Vec::new();
            let mut at = 0;
            while at < image.valid.len() {
                if image.valid[at] == 0 {
                    at += 1;
                    continue;
                }
                let start = at;
                while at < image.valid.len() && image.valid[at] != 0 {
                    at += 1;
                }
                runs.push((start, at - start));
            }
            w.u32(runs.len() as u32);
            for (start, n) in runs {
                w.u32(start as u32).bytes(&image.overlay[start * SECTOR..(start + n) * SECTOR]);
            }
        }
    }
    pub fn load(r: &mut wcn3990::save::Reader<'_>) -> Result<Self> {
        let w = |_| Error::Malformed;
        let mut baselines: [Vec<u8>; 4] = Default::default();
        let mut runs: [Vec<(usize, Vec<u8>)>; 4] = Default::default();
        for i in 0..4 {
            baselines[i] = r.bytes().map_err(w)?.to_vec();
            for _ in 0..r.count(IMAGE_LIMIT / SECTOR).map_err(w)? {
                let start = r.u32().map_err(w)? as usize;
                let bytes = r.bytes().map_err(w)?;
                if bytes.is_empty() || bytes.len() % SECTOR != 0 || start * SECTOR + bytes.len() > IMAGE_LIMIT {
                    return Err(Error::Malformed);
                }
                runs[i].push((start, bytes.to_vec()));
            }
        }
        let mut images = Self::new(baselines)?;
        for (i, path) in Path::ALL.into_iter().enumerate() {
            for (start, bytes) in &runs[i] {
                images.sector(path, start * SECTOR, bytes);
            }
        }
        Ok(images)
    }
    pub fn read(&self, path: Path, offset: usize, out: &mut [u8]) -> Result<()> {
        let end = offset.checked_add(out.len()).ok_or(Error::Bounds)?;
        if end > IMAGE_LIMIT {
            return Err(Error::Bounds);
        }
        let image = &self.images[path.index()];
        // A sector at a time: the overlay where it was written, else the baseline (zero past its end). A 2 MiB read
        // took one lookup and branch per byte before.
        let mut done = 0;
        while done < out.len() {
            let at = offset + done;
            let n = (SECTOR - at % SECTOR).min(out.len() - done);
            let dst = &mut out[done..done + n];
            if image.valid[at / SECTOR] != 0 {
                dst.copy_from_slice(&image.overlay[at..at + n]);
            } else {
                let have = image.baseline.len().saturating_sub(at).min(n);
                if have > 0 {
                    dst[..have].copy_from_slice(&image.baseline[at..at + have]);
                }
                dst[have..].fill(0);
            }
            done += n;
        }
        Ok(())
    }
    /// Only prevalidated complete sectors reach this allocation-free commit.
    pub(crate) fn sector(&mut self, path: Path, offset: usize, bytes: &[u8]) {
        debug_assert!(offset % SECTOR == 0 && bytes.len() % SECTOR == 0 && offset + bytes.len() < IMAGE_LIMIT);
        let image = &mut self.images[path.index()];
        image.overlay[offset..offset + bytes.len()].copy_from_slice(bytes);
        image.valid[offset / SECTOR..(offset + bytes.len()) / SECTOR].fill(1);
    }
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::vec;

    /// The per-byte rule the sector copy replaced: overlay if the sector was written, else baseline, else zero.
    fn reference(images: &Images, path: Path, offset: usize, len: usize) -> Vec<u8> {
        let image = &images.images[path.index()];
        (offset..offset + len)
            .map(|at| if image.valid[at / SECTOR] != 0 { image.overlay[at] } else { image.baseline.get(at).copied().unwrap_or(0) })
            .collect()
    }

    #[test]
    fn sector_copies_read_what_the_per_byte_rule_read() {
        // modemst1-sized baselines, one ending short of a sector boundary.
        let mut images = Images::new([
            (0..2 << 20).map(|b| (b % 251) as u8).collect(),
            (0..(2 << 20) - 300).map(|b| (b % 241) as u8).collect(),
            vec![7; 4096],
            vec![9; 512],
        ])
        .unwrap();
        images.sector(Path::Fs1, 1024, &[0xaa; 1536]);
        images.sector(Path::Fs2, (2 << 20) - 512, &[0xbb; 512]);
        let mut seed = 12345u64;
        let mut next = |m: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % m
        };
        for path in [Path::Fs1, Path::Fs2, Path::Fsg, Path::Fsc] {
            for _ in 0..200 {
                let offset = next(3 << 20);
                let len = next(70_000).min(IMAGE_LIMIT - offset);
                let mut out = vec![0x55; len];
                images.read(path, offset, &mut out).unwrap();
                assert_eq!(out, reference(&images, path, offset, len), "{path:?} {offset:#x}+{len:#x}");
            }
        }
        let mut out = vec![0; 1];
        assert_eq!(images.read(Path::Fs1, IMAGE_LIMIT, &mut out), Err(Error::Bounds));
    }

    /// The 6T modem's first request, 0xffe sectors from sector 2, as a timed copy (printed, not asserted: host speed
    /// is not the phone's). On the phone the kernel reports the same step as `prepare` in its file request line.
    #[test]
    fn a_2_mib_read_costs_this_much_on_the_host() {
        let images = Images::new(core::array::from_fn(|_| vec![1; 2 << 20])).unwrap();
        let mut out = vec![0; 0xffe * 512];
        let started = std::time::Instant::now();
        images.read(Path::Fs1, 0x400, &mut out).unwrap();
        let sector = started.elapsed();
        let started = std::time::Instant::now();
        let old = reference(&images, Path::Fs1, 0x400, out.len());
        let byte = started.elapsed();
        assert_eq!(old, out);
        std::println!("2 MiB image read: sector copies {sector:?}, per-byte rule {byte:?}");
    }
}
