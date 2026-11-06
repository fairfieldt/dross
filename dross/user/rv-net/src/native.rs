//! Native capability adapter. A physical DMA capability alone does not establish
//! GEM coherence: the platform must separately attest `gem-dma-coherent 1`.
use crate::{DMA_BYTES, Hardware};
use dross_abi::{io, vm};
extern crate alloc;
use alloc::{string::String, vec};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
struct Mapping {
    memory: Handle,
    at: u64,
    len: u64,
}
impl Mapping {
    fn new(resource: Handle, physical: u64, len: u64) -> Result<Self, Error> {
        let memory = sys::mem_physical(resource, physical, len)?;
        let at = match sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE) {
            Ok(a) => a,
            Err(e) => {
                let _ = sys::close(memory);
                return Err(e);
            }
        };
        Ok(Self { memory, at, len })
    }
    fn read(&self, register: u32) -> u32 {
        assert!((register as u64) + 4 <= self.len && register % 4 == 0);
        io::device_fence();
        let value = unsafe { ((self.at + register as u64) as *const u32).read_volatile() };
        io::device_fence();
        value
    }
    fn write(&self, register: u32, value: u32) {
        assert!((register as u64) + 4 <= self.len && register % 4 == 0);
        io::device_fence();
        unsafe { ((self.at + register as u64) as *mut u32).write_volatile(value) }
        io::device_fence();
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.len);
        let _ = sys::close(self.memory);
    }
}
struct Dma {
    resource: Handle,
    memory: Handle,
    at: u64,
    physical: u64,
}
impl Drop for Dma {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, DMA_BYTES as u64);
        let _ = sys::close(self.memory);
    }
}
pub struct Native {
    gem: Mapping,
    mgmt: Mapping,
    dma: Option<Dma>,
}
fn pair(boot: &Bootstrap, key: &str) -> Option<(u64, u64)> {
    let mut parts = boot.value(key)?.split_whitespace();
    let parse = |s: &str| u64::from_str_radix(s.strip_prefix("0x")?, 16).ok();
    Some((parse(parts.next()?)?, parse(parts.next()?)?))
}
impl Native {
    pub fn map(boot: &Bootstrap) -> Result<Self, Error> {
        let (base, len) = pair(boot, "gem").ok_or(Error::InvalidArgs)?;
        let (mgmt, mgmt_len) = pair(boot, "gem-mgmt").ok_or(Error::InvalidArgs)?;
        if base != 0x10090000 || len != 0x2000 || mgmt != 0x100a0000 || mgmt_len != 0x1000 {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            gem: Mapping::new(
                boot.handle("resource/gem").ok_or(Error::NotFound)?,
                base,
                len,
            )?,
            mgmt: Mapping::new(
                boot.handle("resource/gem-mgmt").ok_or(Error::NotFound)?,
                mgmt,
                mgmt_len,
            )?,
            dma: None,
        })
    }
    pub fn allocate(&mut self, boot: &Bootstrap) -> Result<(), Error> {
        if self.dma.is_some() {
            return Err(Error::Busy);
        }
        if boot.value("gem-dma-coherent") != Some("1") {
            return Err(Error::AccessDenied);
        }
        let resource = boot.handle("resource/gem-dma").ok_or(Error::NotFound)?;
        let (memory, physical) = sys::dma_buffer_create(resource, DMA_BYTES as u64)?;
        match sys::vm_map(memory, 0, DMA_BYTES as u64, 0, vm::READ | vm::WRITE) {
            Ok(at) => {
                self.dma = Some(Dma {
                    resource,
                    memory,
                    at,
                    physical,
                });
                Ok(())
            }
            Err(e) => {
                let _ = sys::dma_buffer_reclaim(resource, memory);
                let _ = sys::close(memory);
                Err(e)
            }
        }
    }
    /// Caller must first successfully stop the GEM. This is deliberately not a
    /// Drop operation: faults/timeouts leave the kernel pin intact.
    pub fn reclaim_after_stop(&mut self) -> Result<(), Error> {
        if self.gem.read(crate::reg::NCR) & (crate::reg::RE | crate::reg::TE) != 0
            || self.gem.read(crate::reg::TSR) & crate::reg::TGO != 0
            || self.gem.read(crate::reg::RBQP) != 0
            || self.gem.read(crate::reg::TBQP) != 0
        {
            return Err(Error::Busy);
        }
        if let Some(dma) = &self.dma {
            sys::dma_buffer_reclaim(dma.resource, dma.memory)?;
        }
        self.dma.take();
        Ok(())
    }
    fn pointer(&self, offset: usize, len: usize) -> u64 {
        assert!(offset.checked_add(len).is_some_and(|end| end <= DMA_BYTES));
        self.dma.as_ref().expect("DMA not allocated").at + offset as u64
    }
    pub fn management_status(&self) -> u32 {
        self.mgmt.read(0x20)
    }
}
impl Hardware for Native {
    fn read(&self, r: u32) -> u32 {
        self.gem.read(r)
    }
    fn write(&mut self, r: u32, v: u32) {
        self.gem.write(r, v)
    }
    fn management(&mut self, v: u32) {
        self.mgmt.write(0, v)
    }
    fn now(&self) -> u64 {
        sys::clock()
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            core::hint::spin_loop()
        }
    }
    fn physical(&self) -> u64 {
        self.dma.as_ref().expect("DMA not allocated").physical
    }
    fn load(&self, o: usize) -> u32 {
        assert!(o % 4 == 0);
        unsafe { (self.pointer(o, 4) as *const u32).read_volatile() }
    }
    fn store(&mut self, o: usize, v: u32) {
        assert!(o % 4 == 0);
        unsafe { (self.pointer(o, 4) as *mut u32).write_volatile(v) }
    }
    fn read_bytes(&self, o: usize, out: &mut [u8]) {
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.pointer(o, out.len()) as *const u8,
                out.as_mut_ptr(),
                out.len(),
            )
        }
    }
    fn write_bytes(&mut self, o: usize, bytes: &[u8]) {
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.pointer(o, bytes.len()) as *mut u8,
                bytes.len(),
            )
        }
    }
    fn release(&mut self) {
        io::dma_release();
        io::device_fence()
    }
    fn acquire(&mut self) {
        io::device_fence();
        io::dma_acquire()
    }
}
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut result = [0; 6];
    let mut parts = text.split(':');
    for byte in &mut result {
        let part = parts.next()?;
        if part.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    if parts.next().is_some() || !crate::valid_mac(result) {
        return None;
    }
    Some(result)
}

/// A standalone native init receives the kernel's stable execution-test message
/// before platform resources. A supervised service receives named bootstrap only.
pub fn read_bootstrap(channel: Handle) -> Result<(Bootstrap, Option<Handle>), Error> {
    let mut bytes = vec![0; dross_abi::MSG_BYTES];
    let mut handles = vec![Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) = sys::channel_read(channel, &mut bytes, &mut handles, dross_rt::FOREVER)?;
    if n == 16 && nh == 4 && bytes[..n].contains(&0) {
        let system = handles[1];
        for index in [0, 2, 3] {
            sys::close(handles[index])?;
        }
        return Bootstrap::read(channel).map(|boot| (boot, Some(system)));
    }
    parse_bootstrap(&bytes[..n], &handles[..nh]).map(|boot| (boot, None))
}
fn parse_bootstrap(bytes: &[u8], handles: &[Handle]) -> Result<Bootstrap, Error> {
    let text = core::str::from_utf8(bytes).map_err(|_| Error::InvalidArgs)?;
    let mut boot = Bootstrap {
        handles: vec![],
        values: vec![],
    };
    let mut next = 0;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('@') {
            let handle = *handles.get(next).ok_or(Error::InvalidArgs)?;
            boot.handles.push((String::from(name), handle));
            next += 1;
        } else if let Some((key, value)) = line.split_once(' ') {
            boot.values.push((String::from(key), String::from(value)));
        } else if !line.is_empty() {
            return Err(Error::InvalidArgs);
        }
    }
    if next != handles.len() {
        return Err(Error::InvalidArgs);
    }
    Ok(boot)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_bootstrap_preserves_capability_names_and_values() {
        let b = parse_bootstrap(
            b"@resource/gem\ngem 0x10090000 0x2000\ngem-pclk-hz 125125000\n",
            &[Handle(7)],
        )
        .unwrap();
        assert_eq!(b.handle("resource/gem"), Some(Handle(7)));
        assert_eq!(b.value_u64("gem-pclk-hz"), Some(125125000));
        assert!(parse_bootstrap(b"@resource/gem\n", &[]).is_err());
        assert!(parse_bootstrap(b"", &[Handle(7)]).is_err());
        assert_eq!(
            parse_mac("70:b3:d5:92:f4:ae"),
            Some([0x70, 0xb3, 0xd5, 0x92, 0xf4, 0xae])
        );
        assert_eq!(parse_mac("00:00:00:00:00:00"), None);
    }
}
