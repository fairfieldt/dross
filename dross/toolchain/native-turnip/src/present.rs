//! CPU presentation of GPU-completed BGRA pixels through an existing display
//! capability. The firmware scanout remains owned by the display subsystem;
//! this path never maps it into the GPU DMA domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BgraLayout {
    width: usize,
    height: usize,
    stride: usize,
    offset_words: usize,
    mapping_bytes: usize,
}
impl BgraLayout {
    /// `stride` is in pixels, as in the kernel's display bootstrap metadata.
    pub fn new(
        width: u64,
        height: u64,
        stride: u64,
        offset: u64,
        mapping_bytes: u64,
    ) -> Result<Self, &'static str> {
        if width == 0 || height == 0 || stride < width || offset % 4 != 0 || mapping_bytes % 4 != 0
        {
            return Err("invalid display layout");
        }
        let required = stride
            .checked_mul(height)
            .and_then(|v| v.checked_mul(4))
            .and_then(|v| v.checked_add(offset))
            .ok_or("display extent overflow")?;
        if required > mapping_bytes {
            return Err("display capability too small");
        }
        Ok(Self {
            width: usize::try_from(width).map_err(|_| "display width overflow")?,
            height: usize::try_from(height).map_err(|_| "display height overflow")?,
            stride: usize::try_from(stride).map_err(|_| "display stride overflow")?,
            offset_words: usize::try_from(offset / 4).map_err(|_| "display offset overflow")?,
            mapping_bytes: usize::try_from(mapping_bytes)
                .map_err(|_| "display mapping overflow")?,
        })
    }
    pub fn pixels(self) -> usize {
        self.width * self.height
    }
    /// Copy only active pixels, preserving framebuffer padding and offset.
    ///
    /// # Safety
    /// `source` must identify at least `source_pixels` readable, GPU-completed
    /// BGRA words. `destination` must identify the writable display mapping
    /// described by this layout, and must not overlap the source. Both mappings
    /// must remain live throughout the copy. Volatile access preserves the
    /// explicit Normal-NC/device mapping contract.
    pub unsafe fn copy(
        self,
        source: *const u32,
        source_pixels: usize,
        destination: *mut u32,
    ) -> Result<(), &'static str> {
        if source_pixels != self.pixels() {
            return Err("display source extent mismatch");
        }
        for y in 0..self.height {
            for x in 0..self.width {
                let pixel = unsafe { source.add(y * self.width + x).read_volatile() };
                unsafe {
                    destination
                        .add(self.offset_words + y * self.stride + x)
                        .write_volatile(pixel)
                };
            }
        }
        Ok(())
    }
}

/// Keeps the kernel's display claim alive until the caller explicitly returns
/// it. Normal console output stays off-screen while the mapping is held.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub struct Display {
    layout: BgraLayout,
    address: u64,
}
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
impl Display {
    pub fn open(boot: &dross_rt::bootstrap::Bootstrap) -> Result<Self, String> {
        use dross_rt::sys;
        let value = |name| {
            boot.value_u64(name)
                .ok_or_else(|| format!("missing display {name}"))
        };
        if boot.value("format") != Some("bgr") {
            return Err("BGRA display format required".into());
        }
        let capability = boot.handle("display").ok_or("missing display capability")?;
        let bytes = sys::mem_size(capability).map_err(|e| format!("display size {e:?}"))?;
        let layout = BgraLayout::new(
            value("width")?,
            value("height")?,
            value("stride")?,
            value("offset")?,
            bytes,
        )?;
        let address = sys::vm_map(
            capability,
            0,
            bytes,
            0,
            dross_abi::vm::READ | dross_abi::vm::WRITE,
        )
        .map_err(|e| format!("display mapping {e:?}"))?;
        Ok(Self { layout, address })
    }
    pub fn layout(&self) -> BgraLayout {
        self.layout
    }
    /// # Safety
    /// The source requirements of `BgraLayout::copy` apply. The display mapping
    /// is guaranteed by the capability checked in `open`.
    pub unsafe fn present(
        &mut self,
        source: *const u32,
        source_pixels: usize,
    ) -> Result<(), &'static str> {
        unsafe {
            self.layout
                .copy(source, source_pixels, self.address as *mut u32)?;
        }
        dross_abi::io::device_fence();
        Ok(())
    }
    pub fn close(self) -> Result<(), String> {
        dross_rt::sys::vm_unmap(self.address, self.layout.mapping_bytes as u64)
            .map_err(|e| format!("display return {e:?}"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copies_bgra_without_touching_offset_or_row_padding() {
        let layout = BgraLayout::new(2, 2, 4, 4, 36).unwrap();
        let source = [0xff012345, 0xff6789ab, 0xffcdef01, 0xff234567];
        let mut dest = [0x5a5a5a5a; 9];
        unsafe {
            layout
                .copy(source.as_ptr(), source.len(), dest.as_mut_ptr())
                .unwrap();
        }
        assert_eq!(
            dest,
            [
                0x5a5a5a5a, source[0], source[1], 0x5a5a5a5a, 0x5a5a5a5a, source[2], source[3],
                0x5a5a5a5a, 0x5a5a5a5a
            ]
        );
    }
    #[test]
    fn rejects_overflow_short_caps_and_wrong_source_before_writing() {
        for args in [
            (0, 2, 2, 0, 16),
            (2, 2, 1, 0, 16),
            (2, 2, 2, 1, 20),
            (2, 2, 2, 0, 12),
            (1, u64::MAX, u64::MAX, 0, u64::MAX),
        ] {
            assert!(BgraLayout::new(args.0, args.1, args.2, args.3, args.4).is_err());
        }
        let layout = BgraLayout::new(2, 2, 2, 0, 16).unwrap();
        let mut dest = [7; 4];
        assert!(unsafe { layout.copy(core::ptr::null(), 3, dest.as_mut_ptr()) }.is_err());
        assert_eq!(dest, [7; 4]);
    }
}
