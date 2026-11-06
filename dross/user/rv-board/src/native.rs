//! Exclusive FU740 I2C MMIO mapping; byte registers require 32-bit accesses.
use crate::i2c::Registers;
use dross_abi::vm;
use dross_rt::{bootstrap::Bootstrap, sys, Error, Handle};
pub struct Mmio { memory: Handle, base: u64 }
impl Mmio {
    pub fn from_boot(boot: &Bootstrap) -> Result<(Self, u64), Error> {
        let mut values = boot.value("i2c0").ok_or(Error::NotFound)?.split_whitespace();
        let parse = |v: Option<&str>| u64::from_str_radix(v.and_then(|s| s.strip_prefix("0x")).ok_or(Error::InvalidArgs)?, 16).map_err(|_| Error::InvalidArgs);
        let phys = parse(values.next())?; let len = parse(values.next())?;
        if phys != 0x1003_0000 || len != 0x1000 || values.next().is_some() { return Err(Error::InvalidArgs); }
        let hz = boot.value_u64("i2c0-hz").ok_or(Error::InvalidArgs)?;
        let memory = sys::mem_physical(boot.handle("resource/i2c0").ok_or(Error::NotFound)?, phys, len)?;
        let base = match sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE) {
            Ok(base) => base, Err(e) => { let _ = sys::close(memory); return Err(e); },
        };
        Ok((Self { memory, base }, hz))
    }
}
impl Registers for Mmio {
    fn read(&mut self, offset: usize) -> u8 {
        assert!(offset <= 16 && offset % 4 == 0);
        dross_rt::io::device_fence();
        let v = unsafe { ((self.base as usize + offset) as *const u32).read_volatile() };
        dross_rt::io::device_fence(); v as u8
    }
    fn write(&mut self, offset: usize, value: u8) {
        assert!(offset <= 16 && offset % 4 == 0);
        dross_rt::io::device_fence();
        unsafe { ((self.base as usize + offset) as *mut u32).write_volatile(value as u32); }
        dross_rt::io::device_fence();
    }
    fn deadline(&self, ms: u64) -> u64 { sys::after_ms(ms) }
    fn expired(&mut self, end: u64) -> bool { sys::clock() >= end }
}
impl Drop for Mmio {
    fn drop(&mut self) { let _ = sys::vm_unmap(self.base, 0x1000); let _ = sys::close(self.memory); }
}
