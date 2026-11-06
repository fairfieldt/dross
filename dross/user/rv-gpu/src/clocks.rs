//! Lifetime-safe read-only sampling through the card's ATOM clock getters.
use super::*;
use alloc::sync::Arc;
#[derive(Clone)]
pub struct ClockSampler {
    rom: Arc<[u8]>,
    mmio: Arc<Mapping>,
}
impl ClockSampler {
    pub(super) fn new(rom: Vec<u8>, mmio: Arc<Mapping>) -> Self {
        Self {
            rom: rom.into(),
            mmio,
        }
    }
    /// Actual PLL-derived clocks, in 10 kHz units. Does not tune clocks/DPM.
    pub fn sample(&self) -> gpud_platform::Result<atom::Clocks> {
        let image = atom::Image::parse(&self.rom, 0x1002, 0x68f9)?;
        cedar::read_clocks(&image, &mut ReadClocks(&self.mmio))
    }
}
struct ReadClocks<'a>(&'a Mapping);
impl atom::execute::Hardware for ReadClocks<'_> {
    fn read(&mut self, reg: u32) -> gpud_platform::Result<u32> {
        Ok(self.0.read(reg * 4))
    }
    fn write(&mut self, _: u32, _: u32) -> gpud_platform::Result<()> {
        Err(gpud_platform::Error::Unsupported(
            "read-only clock query".into(),
        ))
    }
    fn delay_us(&mut self, _: u32) -> gpud_platform::Result<()> {
        Err(gpud_platform::Error::Unsupported(
            "read-only clock query".into(),
        ))
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
}
