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
    pub fn read(&self, path: Path, offset: usize, out: &mut [u8]) -> Result<()> {
        let end = offset.checked_add(out.len()).ok_or(Error::Bounds)?;
        if end > IMAGE_LIMIT {
            return Err(Error::Bounds);
        }
        let image = &self.images[path.index()];
        for (i, b) in out.iter_mut().enumerate() {
            let at = offset + i;
            *b = if image.valid[at / SECTOR] != 0 {
                image.overlay[at]
            } else {
                image.baseline.get(at).copied().unwrap_or(0)
            };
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
