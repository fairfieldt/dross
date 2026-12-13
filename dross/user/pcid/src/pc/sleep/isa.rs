use super::{ALI_M1533, Fault, Result};

/// 000f is the M1533's documented normal Command, not evidence that its
/// ISA DMA requests have stopped. No legacy DMA owner exists on this
/// profile. Don't try to clear BME or use a generic opened-device receipt
/// for this signature. All other values still face the ordinary BME check.
/// Evidence and limits: user/pcid/ALI-ISA-S3.md.
pub(super) fn check(bdf: u16, id: u32, class_rev: u32, command: u16) -> Result<()> {
    if bdf == 7 << 3 && id == ALI_M1533 && class_rev >> 8 == 0x060100 && command == 0x000f {
        return Err(Fault(bdf, "ALi ISA bridge: legacy DMA not proven idle"));
    }
    Ok(())
}
