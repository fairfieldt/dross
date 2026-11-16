//! Native mappings, DMA memory and the block channel. PCI uses coherent x86 DMA;
//! AArch64 buffers use privileged, range-checked cache maintenance through the kernel.
use crate::block::{Channel, REQUEST_BYTES};
use crate::hci::Hardware;
use alloc::vec::Vec;
use dma_memory::DmaMemory;
use dross_abi::io::{dma_acquire, dma_release};
use dross_abi::rights;
use dross_rt::pci::{DmaBuffer, DmaSpace, Mmio};
use dross_rt::{Error, FOREVER, Handle, sys};

/// A UFS host controller on PCI: UFSHCI's class, subclass and programming interface.
pub const PCI_CLASS: u32 = 0x010901;

pub struct Registers(pub Mmio, Option<Handle>);
impl Registers {
    pub fn pci(mmio: Mmio) -> Self { Self(mmio,None) }
}
impl Drop for Registers {
    fn drop(&mut self) { if let Some(lease)=self.1.take() { let _=sys::close(lease); } }
}

impl Hardware for Registers {
    fn read32(&self, offset: usize) -> u32 {
        self.0.read32(offset)
    }
    fn write32(&mut self, offset: usize, value: u32) {
        self.0.write32(offset, value)
    }
    fn deadline(&self, ms: u64) -> u64 {
        sys::after_ms(ms)
    }
    fn expired(&self, deadline: u64) -> bool {
        sys::clock() >= deadline
    }
    fn pause(&mut self) {
        sys::yield_now();
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            sys::yield_now();
        }
    }
}

impl Registers {
    /// Acquire the real process-bound kernel power/safe-stop lease before mapping
    /// the standard register window. No cold resource or bootstrap boolean substitutes for it.
    #[cfg(target_arch = "aarch64")]
    pub fn sdm845(boot: &dross_rt::bootstrap::Bootstrap) -> Result<Self, Error> {
        let authority=boot.handle("resource/qcom-ufs-power").or_else(||boot.handle("resource/ufs-power")).ok_or(Error::NotFound)?;
        let grant=boot.handle("resource/qcom-ufs-regs").or_else(||boot.handle("resource/ufs-mmio")).ok_or(Error::NotFound)?;
        Self::sdm845_from(authority, grant)
    }
    /// As `sdm845`, from the UFS power grant and register grant themselves, for a thread without the bootstrap.
    #[cfg(target_arch = "aarch64")]
    pub fn sdm845_from(authority: Handle, grant: Handle) -> Result<Self, Error> {
        use dross_abi::vm;
        let lease=sys::platform_power_acquire(authority)?;
        let memory=match sys::mem_physical(grant,crate::qcom::HOST_BASE,crate::qcom::HOST_MAP_BYTES) {
            Ok(memory)=>memory,Err(error)=>{let _=sys::close(lease);return Err(error);}
        };
        let base = match sys::vm_map(memory, 0, crate::qcom::HOST_MAP_BYTES, 0, vm::READ | vm::WRITE) {
            Ok(base) => base,
            Err(error) => { let _ = sys::close(memory);let _=sys::close(lease); return Err(error); }
        };
        // SAFETY: the capability maps this exact window; the real lease remains held by this process and kernel.
        Ok(Self(unsafe { Mmio::from_mapping(memory, base, crate::qcom::HOST_BYTES as usize) },Some(lease)))
    }
}

/// Only a platform-owned apps-SMMU stream group can create this domain. There
/// is no fallback to identity/physical DMA if platform setup is absent.
#[cfg(target_arch = "aarch64")]
pub fn sdm845_dma(boot: &dross_rt::bootstrap::Bootstrap) -> Result<DmaSpace, Error> {
    let authority=boot.handle("resource/qcom-ufs-dma").or_else(||boot.handle("resource/ufs-dma")).ok_or(Error::NotFound)?;
    let group=boot.value_u64("qcom-ufs-dma-group").or_else(||boot.value_u64("ufs-dma-group")).ok_or(Error::InvalidArgs)?;
    if boot.value_u64("qcom-ufs-dma-granule").or_else(||boot.value_u64("ufs-dma-granule")) != Some(4096) {
        return Err(Error::InvalidArgs);
    }
    DmaSpace::platform(authority, group, 4096)
}

/// Memory the device reaches. Dropping it leaves it mapped: only a stopped controller can be trusted with less.
pub struct Buffer(DmaBuffer);

impl Buffer {
    pub fn new(space: &mut DmaSpace, bytes: usize) -> Result<Buffer, Error> {
        space.alloc(bytes).map(Buffer)
    }
    pub fn handle(&self) -> Handle {
        self.0.mem
    }
    /// The same memory again, owning nothing: for users of the controller that take turns with one buffer.
    pub fn view(&self) -> Buffer {
        Buffer(self.0.view())
    }
}

impl DmaMemory for Buffer {
    fn device_address(&self) -> u64 {
        self.0.iova
    }
    fn len(&self) -> usize {
        self.0.len
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        bytes.copy_from_slice(&self.0.slice()[offset..offset + bytes.len()]);
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        self.0.slice()[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    fn flush(&self, _offset: usize, _length: usize) {
        #[cfg(target_arch = "aarch64")]
        self.sync(_offset, _length, dross_abi::dma::sync::CLEAN, false);
        dma_release();
    }
    fn invalidate(&self, _offset: usize, _length: usize) {
        #[cfg(target_arch = "aarch64")]
        self.sync(_offset, _length, dross_abi::dma::sync::INVALIDATE, true);
        dma_acquire();
    }
}

#[cfg(target_arch = "aarch64")]
impl Buffer {
    fn sync(&self, offset: usize, length: usize, operation: u64, invalidate: bool) {
        const { assert!(crate::cache::ALIGN == dross_abi::dma::sync::ALIGN as usize); }
        let span = crate::cache::range(offset, length, self.0.len, invalidate)
            .expect("UFS DMA sync outside backing or sharing a caller cache line");
        if length == 0 { return; }
        // Descriptor writes need not cover a whole line. Cleaning the owned
        // containing lines preserves adjacent bytes. Invalidates stay exact.
        sys::dma_cache_sync(self.0.mem, span.start as u64, span.len() as u64, operation)
            .expect("UFS DMA cache synchronization failed");
    }
}

/// The channel to the block client, and the window it gets once.
pub struct BlockChannel {
    channel: Handle,
    window: Handle,
    buffer: Vec<u8>,
}

impl BlockChannel {
    pub fn new(channel: Handle, window: Handle) -> BlockChannel {
        // As big as a message can be, so that no client can make a read fail by sending too much.
        BlockChannel { channel, window, buffer: alloc::vec![0; dross_abi::MSG_BYTES] }
    }
}

impl Channel for BlockChannel {
    fn receive(&mut self, request: &mut [u8; REQUEST_BYTES]) -> Option<usize> {
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) = sys::channel_read(self.channel, &mut self.buffer, &mut handles, FOREVER).ok()?;
        for &handle in &handles[..count] {
            let _ = sys::close(handle);
        }
        let take = length.min(REQUEST_BYTES);
        request[..take].copy_from_slice(&self.buffer[..take]);
        Some(length)
    }
    fn send(&mut self, reply: &[u8], window: bool) -> bool {
        if !window {
            return sys::channel_write(self.channel, reply, &[]).is_ok();
        }
        let Ok(handle) = sys::dup(self.window, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER) else {
            return false;
        };
        let sent = sys::channel_write(self.channel, reply, &[handle]).is_ok();
        if !sent {
            let _ = sys::close(handle);
        }
        sent
    }
}

/// Ordinary shared CPU RAM; never attached to the device's DMA domain. This
/// keeps clients from seeing or modifying UFS descriptors or response storage.
pub struct CpuWindow {
    memory: dross_rt::owned::Memory,
    mapping: dross_rt::owned::Mapping,
}
impl CpuWindow {
    pub fn new() -> Result<Self, Error> {
        use dross_abi::vm;
        let memory=dross_rt::owned::Memory::create(crate::phone_block::WINDOW_BYTES as u64,0)?;
        let mapping=memory.map(0,crate::phone_block::WINDOW_BYTES as u64,vm::READ|vm::WRITE)?;
        Ok(Self {memory,mapping})
    }
    pub fn handle(&self)->Handle {self.memory.as_handle().as_raw()}
    pub fn read(&self,offset:usize,bytes:&mut[u8]) {
        assert!(offset.checked_add(bytes.len()).is_some_and(|end|end<=self.mapping.len() as usize));
        for (i,byte) in bytes.iter_mut().enumerate() {
            // SAFETY: the owned mapping retains bounds/lifetime. Volatile bytes
            // avoid Rust references aliasing a concurrently mapped client.
            *byte=unsafe{self.mapping.as_ptr().add(offset+i).read_volatile()};
        }
    }
}
impl crate::phone_block::Window for CpuWindow {
    fn len(&self)->usize {self.mapping.len() as usize}
    fn write(&self,offset:usize,bytes:&[u8]) {
        assert!(offset.checked_add(bytes.len()).is_some_and(|end|end<=self.mapping.len() as usize));
        let pointer=self.mapping.as_mut_ptr().expect("writable CPU window");
        for (i,byte) in bytes.iter().enumerate() {
            // SAFETY: same owned mapping/bounds; no DMA/physical alias is given.
            unsafe{pointer.add(offset+i).write_volatile(*byte)};
        }
    }
}

impl crate::probe::scratch::ScratchWindow for CpuWindow {
    fn read(&self,offset:usize,bytes:&mut[u8]) { CpuWindow::read(self,offset,bytes) }
}
