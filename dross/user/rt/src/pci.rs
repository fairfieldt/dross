//! PCI for drivers: the protocol to pcid, and the platform interface a driver programs against. The types
//! follow `gpud-platform` (driver/platform): a `Device` gives config space, BAR mappings (`Mmio`) and MSIs
//! (`IrqEvent`); a `DmaSpace` gives memory at device addresses (`DmaBuffer`) in the device's own IOMMU domain.

use alloc::sync::Arc;
use alloc::vec::Vec;
use dross_abi::{dma, vm, Error};

use crate::sys::{self, Handle};

/// Requests: `op, bdf, a, b, c` as little-endian u32, u32, u64, u64, u64.
pub mod op {
    pub const LIST: u32 = 1;
    pub const FIND: u32 = 2;
    pub const OPEN: u32 = 3;
    pub const CONFIG_READ: u32 = 4;
    pub const CONFIG_WRITE: u32 = 5;
    pub const MAP_BAR: u32 = 6;
    pub const DOMAIN: u32 = 7;
    /// a: bits, b: CPU (`u64::MAX`: any), c: vector index; one notification handle.
    /// Index 0 prefers plain MSI, falling back to MSI-X. On a function with
    /// both capabilities, use MSI_VECTOR for nonzero indexes.
    pub const MSI: u32 = 8;
    pub const DISABLE_IRQS: u32 = 9;
    /// Same-owner release after a transferred Process handle proves successful exit.
    pub const RELEASE: u32 = 10;
    /// Every function this connection owns, after a transferred Process handle proves that run has exited, with
    /// any status: init sends it between the runs of a `service` (DRIVER-RESTART.md). The reply's value is
    /// `RELEASED` plus the number released; Busy if any stays quarantined.
    pub const RELEASE_ALL: u32 = 11;
    pub const RELEASED: u64 = 0x5245_4c41 << 32;
    /// Like RELEASE_ALL, with the exit proof followed by a private reply channel.
    /// Reply on that channel only so unread driver traffic cannot authorize a restart.
    pub const RELEASE_FOR_RESTART: u32 = 12;
    /// Same request fields as MSI. Prefer MSI-X for indexed requests even at index 0.
    pub const MSI_VECTOR: u32 = 13;
    /// The firmware's own configuration access, for the ACPI service's AML (PCI_Config regions, the PCI routing
    /// links): any function's register, opened or not, on the one connection init marks as the firmware's
    /// (`%pci=firmware`), where the host has no ECAM the service could map instead. bdf, a: offset, b: width
    /// (1, 2 or 4, aligned); the value is the reply's. Every other connection is refused.
    pub const FIRMWARE_CONFIG_READ: u32 = 14;
    /// As FIRMWARE_CONFIG_READ, writing c. pcid refuses the IDs, the BARs, the expansion ROM and, on a function a
    /// driver has opened, the command and status registers (`function::firmware_write_allowed`).
    pub const FIRMWARE_CONFIG_WRITE: u32 = 15;
    pub const QUARANTINED: u64 = 0x5155_4152 << 32;
    /// MSI's and MSI_VECTOR's reply value where a function's interrupt is a wired line and not a message (a PC
    /// with no APIC): the handle is the line's binding, which other functions on the line have too, and the
    /// driver answers each interrupt (`IrqEvent::ack`) once its device is quiet. Only index 0.
    pub const WIRED: u64 = 1;
}

/// A pcid receipt for all functions owned by one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseAll {
    Released(u32),
    Quarantined(u32),
}

impl ReleaseAll {
    pub fn value(self) -> u64 {
        match self {
            Self::Released(count) => op::RELEASED | u64::from(count),
            Self::Quarantined(count) => op::QUARANTINED | u64::from(count),
        }
    }

    pub fn decode(bytes: &[u8]) -> sys::Result<Self> {
        let bytes: &[u8; 16] = bytes.try_into().map_err(|_| Error::InvalidArgs)?;
        let status = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        let value = u64::from_le_bytes(bytes[8..].try_into().unwrap());
        if status != 0 {
            return Err(Error::from_status(status).unwrap_or(Error::InvalidArgs));
        }
        let count = value as u32;
        match value & !u64::from(u32::MAX) {
            op::RELEASED => Ok(Self::Released(count)),
            op::QUARANTINED if count != 0 => Ok(Self::Quarantined(count)),
            _ => Err(Error::InvalidArgs),
        }
    }
}

pub const REQUEST_LEN: usize = 32;

#[derive(Clone, Copy, Debug, Default)]
pub struct Request {
    pub op: u32,
    pub bdf: u32,
    pub a: u64,
    pub b: u64,
    pub c: u64,
}

impl Request {
    pub fn encode(&self) -> [u8; REQUEST_LEN] {
        let mut o = [0u8; REQUEST_LEN];
        o[0..4].copy_from_slice(&self.op.to_le_bytes());
        o[4..8].copy_from_slice(&self.bdf.to_le_bytes());
        o[8..16].copy_from_slice(&self.a.to_le_bytes());
        o[16..24].copy_from_slice(&self.b.to_le_bytes());
        o[24..32].copy_from_slice(&self.c.to_le_bytes());
        o
    }

    pub fn decode(b: &[u8]) -> Option<Request> {
        if b.len() != REQUEST_LEN {
            return None;
        }
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        Some(Request {
            op: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            bdf: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            a: u64_at(8),
            b: u64_at(16),
            c: u64_at(24),
        })
    }
}

/// Replies: status (i64, 0 or an `Error`), value (u64), then the op's payload.
pub fn reply(status: Result<u64, Error>, payload: &[u8]) -> Vec<u8> {
    let (s, v) = match status {
        Ok(v) => (0i64, v),
        Err(e) => (e as i64, 0),
    };
    let mut o = Vec::with_capacity(16 + payload.len());
    o.extend_from_slice(&s.to_le_bytes());
    o.extend_from_slice(&v.to_le_bytes());
    o.extend_from_slice(payload);
    o
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Bar {
    pub phys: u64,
    pub size: u64,
    /// Bit 0: I/O space; bit 1: 64-bit; bit 2: prefetchable.
    pub flags: u32,
}

impl Bar {
    pub const IO: u32 = 1;
    pub const MEM64: u32 = 2;
    pub const PREFETCH: u32 = 4;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Info {
    pub bdf: u16,
    pub vendor: u16,
    pub device: u16,
    /// Class, subclass, programming interface.
    pub class: u32,
    pub bars: [Bar; 6],
}

pub const INFO_LEN: usize = 12 + 6 * 20;

impl Info {
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::with_capacity(INFO_LEN);
        o.extend_from_slice(&self.bdf.to_le_bytes());
        o.extend_from_slice(&self.vendor.to_le_bytes());
        o.extend_from_slice(&self.device.to_le_bytes());
        o.extend_from_slice(&[0, 0]);
        o.extend_from_slice(&self.class.to_le_bytes());
        for b in &self.bars {
            o.extend_from_slice(&b.phys.to_le_bytes());
            o.extend_from_slice(&b.size.to_le_bytes());
            o.extend_from_slice(&b.flags.to_le_bytes());
        }
        o
    }

    pub fn decode(b: &[u8]) -> Option<Info> {
        if b.len() < INFO_LEN {
            return None;
        }
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let mut i = Info { bdf: u16_at(0), vendor: u16_at(2), device: u16_at(4), class: u32_at(8), bars: Default::default() };
        for (n, bar) in i.bars.iter_mut().enumerate() {
            let o = 12 + n * 20;
            *bar = Bar { phys: u64_at(o), size: u64_at(o + 8), flags: u32_at(o + 16) };
        }
        Some(i)
    }
}

pub fn bdf_string(bdf: u16) -> alloc::string::String {
    alloc::format!("{:02x}:{:02x}.{}", bdf >> 8, bdf >> 3 & 0x1f, bdf & 7)
}

/// A connection to pcid; clones share it (requests are serialized).
#[derive(Clone)]
pub struct Pci {
    ch: Arc<crate::Lock<Option<Handle>>>,
    timeout_ms: Option<u64>,
}

impl Pci {
    pub fn new(ch: Handle) -> Pci {
        Pci { ch: Arc::new(crate::Lock::new(Some(ch))), timeout_ms: None }
    }

    /// Bound each reply wait after serialization, not the whole caller operation.
    /// A timeout closes the shared endpoint: pcid replies have no
    /// transaction ID, so the connection cannot safely be reused after a late reply.
    /// Existing `new` callers retain their original unbounded startup behavior.
    pub fn with_timeout(ch: Handle, timeout_ms: u64) -> Pci {
        Pci { ch: Arc::new(crate::Lock::new(Some(ch))), timeout_ms: Some(timeout_ms) }
    }

    /// Takes ownership of the outgoing attachments, including when the write fails.
    fn call(&self, r: Request, send: &[Handle]) -> sys::Result<(Vec<u8>, Vec<Handle>)> {
        // Room for the reply: 4 KiB, and MSG_BYTES only for a longer one (sys::channel_read_sized). A 64 KiB buffer for
        // every call, freed between calls whose small allocations then took part of its place, gave usbd a new heap
        // arena for each of its first few calls: 400 KiB of its 700 on vaio-vm.
        let mut buf = Vec::new();
        let mut hs = [Handle(0); 4];
        let (n, nh) = self.ch.with(|slot| {
            let ch = (*slot).ok_or(Error::PeerClosed).and_then(|ch| {
                sys::channel_write(ch, &r.encode(), send)?;
                Ok(ch)
            }).inspect_err(|_| {
                for &handle in send { let _ = sys::close(handle); }
            })?;
            let deadline = self.timeout_ms.map_or(crate::FOREVER, sys::after_ms);
            let result = sys::channel_read_sized(ch, &mut buf, &mut hs, deadline);
            if result == Err(Error::TimedOut) {
                *slot = None;
                let _ = sys::close(ch);
            }
            result
        })?;
        let status = if n < 16 { Error::InvalidArgs as i64 } else { i64::from_le_bytes(buf[0..8].try_into().unwrap()) };
        if status != 0 {
            for &handle in &hs[..nh] { let _ = sys::close(handle); }
            return Err(Error::from_status(status).unwrap_or(Error::BadSyscall));
        }
        buf.truncate(n);
        Ok((buf, hs[..nh].to_vec()))
    }

    fn value(reply: &[u8]) -> u64 {
        u64::from_le_bytes(reply[8..16].try_into().unwrap())
    }

    pub fn list(&self) -> sys::Result<Vec<Info>> {
        let (r, _) = self.call(Request { op: op::LIST, ..Default::default() }, &[])?;
        Ok(r[16..].chunks_exact(INFO_LEN).filter_map(Info::decode).collect())
    }

    /// The `index`th function with this vendor and device ID.
    pub fn find(&self, vendor: u16, device: u16, index: u64) -> sys::Result<u16> {
        let (r, _) = self.call(Request { op: op::FIND, a: (vendor as u64) << 16 | device as u64, b: index, ..Default::default() }, &[])?;
        Ok(Self::value(&r) as u16)
    }

    /// The first function of this class (class << 16 | subclass << 8 | interface).
    pub fn find_class(&self, class: u32) -> sys::Result<u16> {
        let (r, _) = self.call(Request { op: op::FIND, a: 1 << 63 | class as u64, ..Default::default() }, &[])?;
        Ok(Self::value(&r) as u16)
    }

    /// Release a quiesced function after the driver exited successfully. The
    /// server verifies the process handle before dropping its retained domain.
    pub fn release(&self, bdf: u16, exited: Handle) -> sys::Result<()> {
        self.ch.with(|slot| {
            let ch = (*slot).ok_or(Error::PeerClosed)?;
            let process = sys::dup(exited, dross_abi::rights::WAIT | dross_abi::rights::TRANSFER)?;
            let request = Request { op: op::RELEASE, bdf: bdf as u32, ..Default::default() }.encode();
            if let Err(error) = sys::channel_write(ch, &request, &[process]) {
                let _ = sys::close(process);
                return Err(error);
            }
            let mut bytes = [0u8; 16]; let mut handles = [Handle(0); 4];
            let result = sys::channel_read(ch, &mut bytes, &mut handles, sys::after_ms(self.timeout_ms.unwrap_or(2000)));
            if result == Err(Error::TimedOut) {
                *slot = None;
                let _ = sys::close(ch);
            }
            let (n, nh) = result?;
            for &handle in &handles[..nh] { let _ = sys::close(handle); }
            if n != 16 || nh != 0 { return Err(Error::InvalidArgs); }
            let status = i64::from_le_bytes(bytes[..8].try_into().unwrap());
            if status == 0 { Ok(()) } else { Err(Error::from_status(status).unwrap_or(Error::BadSyscall)) }
        })
    }

    /// A register of any function, as the firmware reads it (`op::FIRMWARE_CONFIG_READ`): only on the connection init
    /// marks as the firmware's.
    pub fn firmware_config_read(&self, bdf: u16, offset: u16, width: u8) -> sys::Result<u32> {
        let request = Request { op: op::FIRMWARE_CONFIG_READ, bdf: bdf as u32, a: offset as u64, b: width as u64, c: 0 };
        self.call_value(request).map(|value| value as u32)
    }

    /// A firmware write (`op::FIRMWARE_CONFIG_WRITE`), filtered by pcid.
    pub fn firmware_config_write(&self, bdf: u16, offset: u16, width: u8, value: u32) -> sys::Result<()> {
        let request = Request { op: op::FIRMWARE_CONFIG_WRITE, bdf: bdf as u32, a: offset as u64, b: width as u64, c: value as u64 };
        self.call_value(request).map(|_| ())
    }

    /// A request whose reply is a status and a value alone, read without `call`'s large buffer: AML can make many.
    fn call_value(&self, r: Request) -> sys::Result<u64> {
        let mut reply = [0u8; 16];
        let mut handles = [Handle(0); 4];
        let (n, nh) = self.ch.with(|slot| {
            let ch = (*slot).ok_or(Error::PeerClosed)?;
            sys::channel_write(ch, &r.encode(), &[])?;
            let deadline = self.timeout_ms.map_or(crate::FOREVER, sys::after_ms);
            let result = sys::channel_read(ch, &mut reply, &mut handles, deadline);
            if result == Err(Error::TimedOut) {
                *slot = None;
                let _ = sys::close(ch);
            }
            result
        })?;
        for &handle in &handles[..nh] { let _ = sys::close(handle); }
        if n != 16 {
            return Err(Error::InvalidArgs);
        }
        match i64::from_le_bytes(reply[..8].try_into().unwrap()) {
            0 => Ok(Self::value(&reply)),
            status => Err(Error::from_status(status).unwrap_or(Error::BadSyscall)),
        }
    }

    /// Takes ownership of a function: nobody else can open it until this connection closes.
    pub fn open(&self, bdf: u16) -> sys::Result<Device> {
        let (r, _) = self.call(Request { op: op::OPEN, bdf: bdf as u32, ..Default::default() }, &[])?;
        let info = Info::decode(&r[16..]).ok_or(Error::InvalidArgs)?;
        Ok(Device { pci: self.clone(), info })
    }
}

/// One PCI function owned by this driver.
pub struct Device {
    pci: Pci,
    pub info: Info,
}

impl Device {
    pub fn bdf(&self) -> u16 {
        self.info.bdf
    }

    pub fn config_read(&self, offset: u16, size: u8) -> sys::Result<u32> {
        let (r, _) = self.pci.call(Request { op: op::CONFIG_READ, bdf: self.info.bdf as u32, a: offset as u64, b: size as u64, c: 0 }, &[])?;
        Ok(Pci::value(&r) as u32)
    }

    /// Writes are filtered by pcid: IDs, BARs, the ROM and the MSI/MSI-X capabilities are its own.
    pub fn config_write(&self, offset: u16, size: u8, value: u32) -> sys::Result<()> {
        self.pci.call(Request { op: op::CONFIG_WRITE, bdf: self.info.bdf as u32, a: offset as u64, b: size as u64, c: value as u64 }, &[]).map(|_| ())
    }

    /// Turns on memory decoding and bus mastering.
    pub fn enable(&self) -> sys::Result<()> {
        let cmd = self.config_read(4, 2)?;
        self.config_write(4, 2, cmd | 0x6)
    }

    /// The expansion ROM as memory (pcid's BAR 6, on a board where pcid places it), whose decoding the driver turns
    /// on with bit 0 of config 0x30.
    pub fn rom(&self) -> sys::Result<Handle> {
        let (_, hs) = self.pci.call(Request { op: op::MAP_BAR, bdf: self.info.bdf as u32, a: 6, ..Default::default() }, &[])?;
        hs.first().copied().ok_or(Error::InvalidArgs)
    }

    /// BAR `n` as a physical-memory grant of its own (MAP_BAR with b = 1), from which the driver makes memory for
    /// parts of it with `mem_physical`.
    pub fn bar_grant(&self, n: usize) -> sys::Result<Handle> {
        let (_, hs) = self.pci.call(Request { op: op::MAP_BAR, bdf: self.info.bdf as u32, a: n as u64, b: 1, c: 0 }, &[])?;
        hs.first().copied().ok_or(Error::InvalidArgs)
    }

    /// I/O BAR `n`'s ports, enabled for this process (a PC's pcid; other brokers have no I/O space to give).
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn io_bar(&self, n: usize) -> sys::Result<crate::port::Ports> {
        let bar = self.info.bars.get(n).copied().ok_or(Error::InvalidArgs)?;
        if bar.flags & Bar::IO == 0 || bar.size == 0 || bar.phys + bar.size > 0x10000 {
            return Err(Error::InvalidArgs);
        }
        let (_, hs) = self.pci.call(Request { op: op::MAP_BAR, bdf: self.info.bdf as u32, a: n as u64, ..Default::default() }, &[])?;
        let grant = *hs.first().ok_or(Error::InvalidArgs)?;
        let ports = crate::port::Ports::claim(grant, bar.phys as u16, bar.size as u16);
        // The ports stay this process's; the grant has done its work.
        let _ = sys::close(grant);
        ports
    }

    pub fn map_bar(&self, n: usize) -> sys::Result<Mmio> {
        let bar = self.info.bars.get(n).copied().ok_or(Error::InvalidArgs)?;
        let (_, hs) = self.pci.call(Request { op: op::MAP_BAR, bdf: self.info.bdf as u32, a: n as u64, ..Default::default() }, &[])?;
        let mem = *hs.first().ok_or(Error::InvalidArgs)?;
        let size = sys::mem_size(mem)?;
        let base = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE)?;
        Ok(Mmio { mem, base: base + (bar.phys & 0xfff), len: bar.size as usize })
    }

    /// The device's DMA domain (devices can only reach what is mapped there).
    pub fn dma_space(&self) -> sys::Result<DmaSpace> {
        let (_, hs) = self.pci.call(Request { op: op::DOMAIN, bdf: self.info.bdf as u32, ..Default::default() }, &[])?;
        Ok(DmaSpace { domain: *hs.first().ok_or(Error::InvalidArgs)?, next: DmaSpace::FIRST, granule: 4096, #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))] physical: None, group: 0, grouped: Vec::new(), live: (0, 0) })
    }

    /// Programs the device's MSI (or MSI-X vector 0) to signal `bits` on `notification` (which stays the
    /// driver's). Where interrupts are wired lines (`op::WIRED`) this is the function's line, which it may share:
    /// the driver must tolerate interrupts that aren't its device's, and answer every one (`IrqEvent::wait` does,
    /// and `IrqEvent::ack` for a driver with a wait of its own).
    pub fn enable_msi(&self, notification: Handle, bits: u64) -> sys::Result<IrqEvent> {
        self.request_irq(op::MSI, notification, bits, 0)
    }

    /// MSI-X vector `index` (MSI if the function has no MSI-X: then only index 0).
    /// Requires a broker that supports MSI_VECTOR. Older brokers reject this
    /// request. Drivers using plain MSI can use enable_msi on either broker.
    pub fn enable_vector(&self, notification: Handle, bits: u64, index: u32) -> sys::Result<IrqEvent> {
        self.request_irq(op::MSI_VECTOR, notification, bits, index)
    }

    fn request_irq(&self, op: u32, notification: Handle, bits: u64, index: u32) -> sys::Result<IrqEvent> {
        let n = sys::dup(notification, dross_abi::rights::ALL)?;
        let (r, hs) = self.pci.call(Request { op, bdf: self.info.bdf as u32, a: bits, b: u64::MAX, c: index as u64 }, &[n])?;
        let [irq] = hs.as_slice() else {
            for handle in hs { let _ = sys::close(handle); }
            return Err(Error::InvalidArgs);
        };
        Ok(IrqEvent { notification, bits, irq: *irq, wired: Pci::value(&r) == op::WIRED })
    }

    /// Turns MSI and MSI-X off. pcid keeps its routes and returns Busy if it cannot confirm disable.
    pub fn disable_irqs(&self) -> sys::Result<()> {
        self.pci.call(Request { op: op::DISABLE_IRQS, bdf: self.info.bdf as u32, ..Default::default() }, &[]).map(|_| ())
    }
}

/// A mapped memory BAR.
pub struct Mmio {
    pub mem: Handle,
    base: u64,
    len: usize,
}

impl Mmio {
    /// # Safety
    /// The caller owns a live writable device mapping for the entire range and
    /// retains its memory handle until this view is no longer used.
    pub unsafe fn from_mapping(mem: Handle, base: u64, len: usize) -> Self {
        Self { mem, base, len }
    }

    fn at(&self, offset: usize, size: usize) -> u64 {
        assert!(offset.is_multiple_of(size) && offset.checked_add(size).is_some_and(|end| end <= self.len),
            "mmio access at {offset:#x} past {:#x} or misaligned", self.len);
        self.base + offset as u64
    }
    pub fn write8(&self, offset: usize, value: u8) {
        crate::io::device_fence();
        unsafe { (self.at(offset, 1) as *mut u8).write_volatile(value) };
        crate::io::device_fence();
    }
    pub fn read16(&self, offset: usize) -> u16 {
        crate::io::device_fence();
        let value = unsafe { (self.at(offset, 2) as *const u16).read_volatile() };
        crate::io::device_fence(); value
    }
    pub fn write16(&self, offset: usize, value: u16) {
        crate::io::device_fence();
        unsafe { (self.at(offset, 2) as *mut u16).write_volatile(value) };
        crate::io::device_fence();
    }
    pub fn read32(&self, offset: usize) -> u32 {
        crate::io::device_fence();
        // SAFETY: inside the mapped BAR.
        let value = unsafe { (self.at(offset, 4) as *const u32).read_volatile() };
        crate::io::device_fence(); value
    }
    pub fn write32(&self, offset: usize, v: u32) {
        crate::io::device_fence();
        // SAFETY: as above.
        unsafe { (self.at(offset, 4) as *mut u32).write_volatile(v) }
        crate::io::device_fence();
    }
    pub fn read64(&self, offset: usize) -> u64 {
        crate::io::device_fence();
        // SAFETY: as above.
        let value = unsafe { (self.at(offset, 8) as *const u64).read_volatile() };
        crate::io::device_fence(); value
    }
    pub fn write64(&self, offset: usize, v: u64) {
        crate::io::device_fence();
        // SAFETY: as above.
        unsafe { (self.at(offset, 8) as *mut u64).write_volatile(v) }
        crate::io::device_fence();
    }
    pub fn read8(&self, offset: usize) -> u8 {
        crate::io::device_fence();
        // SAFETY: as above.
        let value = unsafe { (self.at(offset, 1) as *const u8).read_volatile() };
        crate::io::device_fence(); value
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn as_ptr(&self) -> *mut u8 {
        self.base as *mut u8
    }
}

/// A device's view of memory.
pub struct DmaSpace {
    domain: Handle,
    next: u64,
    granule: u64,
    #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))]
    physical: Option<(Handle, Vec<(Handle, u64, u64)>)>,
    /// New buffers join this group; zero is the space's lifetime and is never freed.
    group: u32,
    grouped: Vec<(u32, Handle, u64, u64, u64)>,
    live: (usize, u64),
}

impl DmaSpace {
    /// A stream-group capability, distinct from PCI attachment. Kernel validation enforces the supplied device granule.
    #[cfg(target_arch="aarch64")]
    pub fn platform(authority: Handle, device: u64, granule: u64) -> sys::Result<Self> {
        if !granule.is_power_of_two() || !(4096..=2 << 20).contains(&granule) { return Err(Error::InvalidArgs); }
        let domain = Handle(sys::raw(dross_abi::sys::DMA_DOMAIN_CREATE, [authority.0 as u64, device, 0, 0, 0, 0])? as u32);
        Ok(Self { domain, next: Self::FIRST, granule, group: 0, grouped: Vec::new(), live: (0, 0) })
    }
    /// As `platform`, allocating device addresses upward from `first`, for a
    /// domain whose kernel window starts there.
    #[cfg(target_arch="aarch64")]
    pub fn platform_at(authority: Handle, device: u64, granule: u64, first: u64) -> sys::Result<Self> {
        if first % granule != 0 { return Err(Error::InvalidArgs); }
        let mut space = Self::platform(authority, device, granule)?;
        space.next = first;
        Ok(space)
    }
    /// A domain a previous run of the same driver handed over (DRIVER-RESTART.md), whose mappings stay live.
    /// New buffers go at or above `next`, which that run passed along with the domain.
    #[cfg(target_arch="aarch64")]
    pub fn adopt(domain: Handle, granule: u64, next: u64) -> sys::Result<Self> {
        if !granule.is_power_of_two() || !(4096..=2 << 20).contains(&granule) || next % granule != 0 {
            return Err(Error::InvalidArgs);
        }
        Ok(Self { domain, next, granule, group: 0, grouped: Vec::new(), live: (0, 0) })
    }
    /// Where the next buffer would start, for a handoff.
    pub fn next(&self) -> u64 {
        self.next
    }
    /// Explicit coherent physical DMA, with no device address isolation.
    /// # Safety
    /// Caller controls the bus master exclusively and retains this space until
    /// halt/BME-off is established. No IOMMU operation falls back to this mode.
    #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))]
    pub unsafe fn trusted_physical(authority: Handle) -> Self {
        Self { domain: Handle(0), next: Self::FIRST, granule: 4096, physical: Some((authority,Vec::new())), group: 0, grouped: Vec::new(), live: (0, 0) }
    }
    /// # Safety
    /// The controller is halted with bus mastering disabled, and all returned
    /// DmaBuffer views must never be used again. Kernel pins survive a crash or
    /// lost owner without this call; reclaim only after proven quiescence.
    #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))]
    pub unsafe fn reclaim_physical_quiescent(&mut self) -> sys::Result<()> {
        let (authority, retained) = self.physical.as_mut().ok_or(Error::WrongType)?;
        for &(memory,ptr,len) in retained.iter() {
            sys::dma_buffer_reclaim(*authority,memory)?;
            sys::vm_unmap(ptr,len)?;sys::close(memory)?;
        }
        retained.clear();self.grouped.clear();self.live=(0,0);Ok(())
    }

    /// Buffers from now on belong to `group`, for one `free_group`. Returns the previous group.
    pub fn set_group(&mut self, group: u32) -> u32 {
        core::mem::replace(&mut self.group, group)
    }

    /// Unmaps and returns every buffer of a nonzero group.
    /// # Safety
    /// The device can no longer reach these buffers, and their DmaBuffer views must never be used again.
    pub unsafe fn free_group(&mut self, group: u32) -> sys::Result<()> {
        assert_ne!(group, 0);
        let mut at = 0;
        while at < self.grouped.len() {
            let (g, mem, ptr, iova, size) = self.grouped[at];
            if g != group { at += 1; continue; }
            self.grouped.swap_remove(at);
            #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))]
            if let Some((authority,retained)) = self.physical.as_mut() {
                sys::dma_buffer_reclaim(*authority,mem)?;
                retained.retain(|r|r.0 != mem);
            } else {
                sys::dma_unmap(self.domain, iova, size)?;
            }
            #[cfg(not(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86")))]
            sys::dma_unmap(self.domain, iova, size)?;
            sys::vm_unmap(ptr, size)?;
            sys::close(mem)?;
            self.live = (self.live.0 - 1, self.live.1 - size);
        }
        Ok(())
    }

    /// Stops tracking all groups; their memory stays allocated for the life of the space.
    pub fn forget_groups(&mut self) {
        self.grouped.clear();
    }

    /// Buffers and bytes this space holds.
    pub fn usage(&self) -> (usize, u64) {
        self.live
    }

    /// The domain, for callers that place mappings themselves.
    pub fn domain(&self) -> Handle {
        #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))]
        assert!(self.physical.is_none(), "physical DMA has no IOMMU domain");
        self.domain
    }

    /// IOVAs start above 1 MiB (a zero or tiny device address is more often a bug than a buffer).
    pub const FIRST: u64 = 1 << 20;

    /// Device addresses from `FIRST` up to `end` that a domain can map: the
    /// kernel refuses the x86 MSI window (and the HyperTransport range, above any `end` used here).
    pub fn usable(end: u64) -> [core::ops::Range<u64>; 2] {
        [Self::FIRST..dma::MSI_WINDOW.start.min(end), dma::MSI_WINDOW.end..end]
    }

    /// Pinned, zeroed memory mapped for the CPU and at a fresh device address, readable and writable by the
    /// device.
    pub fn alloc(&mut self, size: usize) -> sys::Result<DmaBuffer> {
        self.alloc_with(size, dma::READ | dma::WRITE)
    }

    /// As `alloc`, with the device's access (`dross_abi::dma` flags).
    pub fn alloc_with(&mut self, size: usize, access: u64) -> sys::Result<DmaBuffer> {
        #[cfg(any(target_arch="riscv64",target_arch="riscv32",target_arch="x86"))]
        if let Some((authority,retained)) = self.physical.as_mut() {
            if access != dma::READ | dma::WRITE { return Err(Error::InvalidArgs); }
            let size = (size as u64).checked_add(4095).ok_or(Error::InvalidArgs)? & !4095;
            retained.try_reserve(1).map_err(|_|Error::NoMemory)?;
            let (mem,iova) = sys::dma_buffer_create(*authority,size)?;
            let ptr = match sys::vm_map(mem,0,size,0,vm::READ|vm::WRITE) {
                Ok(ptr)=>ptr,Err(e)=>{let _=sys::dma_buffer_reclaim(*authority,mem);let _=sys::close(mem);return Err(e);}
            };
            retained.push((mem,ptr,size));
            self.track(mem,ptr,iova,size);
            return Ok(DmaBuffer{mem,domain:Handle(0),ptr,iova,len:size as usize});
        }
        let size = (size as u64).checked_next_multiple_of(self.granule).ok_or(Error::InvalidArgs)?;
        let mem = sys::mem_create(size, if self.granule > 4096 { vm::CONTIGUOUS } else { 0 })?;
        let ptr = match sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE) {
            Ok(ptr) => ptr,
            Err(error) => { let _ = sys::close(mem); return Err(error); }
        };
        let align = if size >= 2 << 20 { 2 << 20 } else { self.granule };
        let mut iova = self.next.next_multiple_of(align);
        if iova < dma::MSI_WINDOW.end && iova + size > dma::MSI_WINDOW.start {
            iova = dma::MSI_WINDOW.end.next_multiple_of(align);
        }
        if let Err(error) = sys::dma_map(self.domain, mem, 0, size, iova, access) {
            let _ = sys::vm_unmap(ptr, size);
            let _ = sys::close(mem);
            return Err(error);
        }
        self.next = iova + size + self.granule;
        self.track(mem, ptr, iova, size);
        Ok(DmaBuffer { mem, domain: self.domain, ptr, iova, len: size as usize })
    }

    /// Private kernel-guaranteed Normal-NC RAM for CPU/device shared control structures.
    /// The platform domain capability authorizes this allocation; there is no WB fallback.
    pub fn alloc_noncached(&mut self, size: usize) -> sys::Result<DmaBuffer> {
        let size = (size as u64).checked_next_multiple_of(self.granule).ok_or(Error::InvalidArgs)?;
        if size == 0 { return Err(Error::InvalidArgs); }
        let align = if size >= 2 << 20 { 2 << 20 } else { self.granule };
        let mut iova = self.next.checked_next_multiple_of(align).ok_or(Error::OutOfRange)?;
        if iova < dma::MSI_WINDOW.end && iova.checked_add(size).ok_or(Error::OutOfRange)? > dma::MSI_WINDOW.start {
            iova = dma::MSI_WINDOW.end.checked_next_multiple_of(align).ok_or(Error::OutOfRange)?;
        }
        let next = iova.checked_add(size).and_then(|v|v.checked_add(self.granule)).ok_or(Error::OutOfRange)?;
        let mem = sys::dma_memory_nc_create(self.domain,size)?;
        let ptr = match sys::vm_map(mem,0,size,0,vm::READ | vm::WRITE) {
            Ok(ptr) => ptr, Err(e) => { let _=sys::close(mem); return Err(e); }
        };
        if let Err(e) = sys::dma_map(self.domain,mem,0,size,iova,dma::READ | dma::WRITE) {
            let _=sys::vm_unmap(ptr,size); let _=sys::close(mem); return Err(e);
        }
        self.next=next; self.track(mem,ptr,iova,size);
        Ok(DmaBuffer{mem,domain:self.domain,ptr,iova,len:size as usize})
    }

    fn track(&mut self, mem: Handle, ptr: u64, iova: u64, size: u64) {
        self.live = (self.live.0 + 1, self.live.1 + size);
        if self.group != 0 { self.grouped.push((self.group, mem, ptr, iova, size)); }
    }
}

pub struct DmaBuffer {
    pub mem: Handle,
    /// Zero when translation is managed by the owner or in explicit physical
    /// mode; in either case this is not a kernel IOMMU-domain handle.
    pub domain: Handle,
    pub ptr: u64,
    pub iova: u64,
    pub len: usize,
}

impl DmaBuffer {
    /// A buffer an earlier run handed over with its domain (`DmaSpace::adopt`): its memory, mapped again for
    /// this process's CPU. The device mapping at `iova` is unchanged.
    pub fn adopt(mem: Handle, domain: Handle, iova: u64, len: usize) -> sys::Result<Self> {
        let ptr = sys::vm_map(mem, 0, len as u64, 0, vm::READ | vm::WRITE)?;
        Ok(Self { mem, domain, ptr, iova, len })
    }
    /// Another view of the same memory, which owns nothing.
    pub fn view(&self) -> DmaBuffer {
        DmaBuffer { mem: self.mem, domain: self.domain, ptr: self.ptr, iova: self.iova, len: self.len }
    }
    pub fn as_ptr<T>(&self) -> *mut T {
        self.ptr as *mut T
    }
    pub fn read32(&self, offset: usize) -> u32 {
        assert!(offset + 4 <= self.len);
        // SAFETY: inside the buffer.
        unsafe { ((self.ptr + offset as u64) as *const u32).read_volatile() }
    }
    pub fn write32(&self, offset: usize, v: u32) {
        assert!(offset + 4 <= self.len);
        // SAFETY: inside the buffer.
        unsafe { ((self.ptr + offset as u64) as *mut u32).write_volatile(v) }
    }
    pub fn slice(&self) -> &mut [u8] {
        // SAFETY: the buffer is this mapping; the device may write it concurrently, as with any DMA buffer.
        unsafe { core::slice::from_raw_parts_mut(self.ptr as *mut u8, self.len) }
    }
}

/// An interrupt arriving as bits on a notification.
pub struct IrqEvent {
    pub notification: Handle,
    pub bits: u64,
    pub irq: Handle,
    wired: bool,
}

impl IrqEvent {
    /// A vector the platform's MSI receiver demultiplexes onto `notification`.
    /// The receiver owns completion, so waiting only drains this notification.
    #[cfg(any(target_arch="riscv64",target_arch="riscv32"))]
    pub fn demultiplexed(notification:Handle,bits:u64)->sys::Result<Self> {
        Ok(Self {irq:sys::dup(notification,dross_abi::rights::WAIT)?,notification,bits,wired:false})
    }

    pub fn wired(resource:Handle,source:u32,notification:Handle,bits:u64,cpu:u32)->sys::Result<Self> {
        Ok(Self {irq:sys::irq_bind(resource,source,notification,bits,cpu)?,notification,bits,wired:true})
    }

    /// Whether this is a wired line, which stays masked from each interrupt until its owners have answered.
    pub fn is_wired(&self) -> bool {
        self.wired
    }

    /// Answers a wired line's interrupt: the driver has quieted its device, or found the interrupt wasn't its
    /// device's (a shared line). Nothing to do for a message-signalled interrupt. `wait` does this itself; a
    /// driver that waits on its notification some other way calls this before each wait.
    pub fn ack(&self) -> sys::Result<()> {
        if self.wired {
            sys::irq_ack(self.irq)?;
        }
        Ok(())
    }

    /// Waits for this interrupt (other bits that arrive meanwhile are returned too).
    pub fn wait(&self, deadline: u64) -> sys::Result<u64> {
        // The driver drains events and clears device pending state before
        // waiting. Complete the masked PLIC claim only after that deassertion.
        self.ack()?;
        sys::notify_wait(self.notification, deadline)
    }
}
