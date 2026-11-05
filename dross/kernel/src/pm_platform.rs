//! Private platform half of S3. Driver-owned PCI restoration stays with pcid.
//! Every allocation/mapping is established at boot, before any CPU is parked.
use crate::{cpu, firmware::Acpi, iommu, mem, pm, smp, time};
use acpi::{
    Gas,
    ivrs::{Block, Ivrs},
    madt::{Entry, Madt},
    mcfg::Ecam,
};
use alloc::vec::Vec;
use core::{
    arch::asm,
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::{
    Error,
    pm::{self as abi, Request},
};
use spin::Mutex;
use x86_64::instructions::port::Port;

struct Range {
    ecam: Ecam,
    at: u64,
}
struct IoApic {
    at: u64,
    id: u32,
    entries: Vec<u64>,
}
impl IoApic {
    fn read(&self, index: u32) -> u32 {
        unsafe {
            (self.at as *mut u32).write_volatile(index);
            ((self.at + 16) as *const u32).read_volatile()
        }
    }
    fn write(&self, index: u32, value: u32) {
        unsafe {
            (self.at as *mut u32).write_volatile(index);
            ((self.at + 16) as *mut u32).write_volatile(value);
        }
    }
    fn capture(&mut self) -> Result<(), Error> {
        if ((self.read(1) >> 16) & 255) as usize + 1 != self.entries.len() {
            return Err(Error::NotFound);
        }
        self.id = self.read(0);
        for i in 0..self.entries.len() {
            let low = self.read(0x10 + i as u32 * 2);
            if low & (1 << 16) == 0 {
                return Err(Error::Busy);
            }
            self.entries[i] = low as u64 | ((self.read(0x11 + i as u32 * 2) as u64) << 32);
        }
        Ok(())
    }
    fn restore(&self) -> Result<(), Error> {
        if ((self.read(1) >> 16) & 255) as usize + 1 != self.entries.len() {
            return Err(Error::NotFound);
        }
        // Mask each firmware route before changing its destination/vector.
        for i in 0..self.entries.len() {
            self.write(0x10 + i as u32 * 2, 1 << 16);
        }
        self.write(0, self.id);
        if self.read(0) & 0x0f000000 != self.id & 0x0f000000 {
            return Err(Error::NotFound);
        }
        for (i, &entry) in self.entries.iter().enumerate() {
            self.write(0x11 + i as u32 * 2, (entry >> 32) as u32);
            self.write(0x10 + i as u32 * 2, entry as u32 & 0x1afff);
            if self.read(0x10 + i as u32 * 2) & 0x1afff != entry as u32 & 0x1afff
                || self.read(0x11 + i as u32 * 2) != (entry >> 32) as u32
            {
                return Err(Error::NotFound);
            }
        }
        Ok(())
    }
}
struct KernelPci {
    at: u64,
    bdf: u16,
    id: u32,
    cap: u16,
    base: u64,
    command: u16,
    lo: u32,
    hi: u32,
    pm: Option<(u16, u16, u16)>,
    ht_msi: Option<(u16, u16)>,
    cap_head: u8,
    cap_headers: [(u16, u16); 48],
    cap_count: usize,
}
impl KernelPci {
    fn snapshot(&mut self) -> Result<(), Error> {
        if r32(self.at) != self.id || r8(self.at + u64::from(self.cap)) != 0xf {
            return Err(Error::NotFound);
        }
        self.command = r16(self.at + 4);
        self.lo = r32(self.at + u64::from(self.cap) + 4);
        self.hi = r32(self.at + u64::from(self.cap) + 8);
        if ((self.hi as u64) << 32 | u64::from(self.lo & 0xffffc000)) != self.base {
            return Err(Error::InvalidArgs);
        }
        self.cap_head = r8(self.at + 0x34);
        let mut cap = self.cap_head as u16;
        let mut seen = 0u64;
        self.pm = None;
        self.ht_msi = None;
        self.cap_count = 0;
        while cap != 0 {
            if !(0x40..=0xfc).contains(&cap) || cap & 3 != 0 || seen & (1u64 << (cap / 4)) != 0 {
                return Err(Error::InvalidArgs);
            }
            seen |= 1u64 << (cap / 4);
            self.cap_headers[self.cap_count] = (cap, r16(self.at + cap as u64));
            self.cap_count += 1;
            if r8(self.at + cap as u64) == 1 {
                if cap > 0xf8 {
                    return Err(Error::InvalidArgs);
                }
                let control = r16(self.at + cap as u64 + 4);
                if control & 3 != 0 {
                    return Err(Error::Busy);
                }
                self.pm = Some((cap, r16(self.at + cap as u64 + 2), control & !0x8000));
            }
            if r8(self.at + cap as u64) == 8 {
                let control = r16(self.at + cap as u64 + 2);
                if control & 0xf800 == 0xa800 {
                    // Deck HT MSI mapping uses the fixed FEE00000 aperture.
                    // A programmable mapping needs a separate retained owner.
                    if control & 2 == 0 {
                        return Err(Error::NotFound);
                    }
                    self.ht_msi = Some((cap, control));
                }
            }
            cap = r8(self.at + cap as u64 + 1) as u16;
        }
        Ok(())
    }
    fn restore(&self) -> Result<(), Error> {
        if r32(self.at) != self.id || r8(self.at + u64::from(self.cap)) != 0xf {
            return Err(Error::NotFound);
        }
        // Validate the current capability chain before any saved offset is
        // used as a write target. Firmware may not silently move/change it.
        if r8(self.at + 0x34) != self.cap_head {
            return Err(Error::NotFound);
        }
        for &(cap, header) in &self.cap_headers[..self.cap_count] {
            if r16(self.at + cap as u64) != header {
                return Err(Error::NotFound);
            }
        }
        if let Some((cap, pmc, control)) = self.pm {
            if r8(self.at + cap as u64) != 1 || r16(self.at + cap as u64 + 2) != pmc {
                return Err(Error::NotFound);
            }
            w16(self.at + cap as u64 + 4, control);
            time::delay_us(10_000);
            if r16(self.at + cap as u64 + 4) & 3 != 0 {
                return Err(Error::NotFound);
            }
        }
        if let Some((cap, control)) = self.ht_msi {
            if r8(self.at + cap as u64) != 8 || r16(self.at + cap as u64 + 2) & !1 != control & !1 {
                return Err(Error::NotFound);
            }
            w16(self.at + cap as u64 + 2, control);
            if r16(self.at + cap as u64 + 2) != control {
                return Err(Error::NotFound);
            }
        }
        // Secure-device aperture, not a normal endpoint BAR. Bit0 can lock
        // the low half; a firmware change that cannot be restored fails shut.
        if r32(self.at + self.cap as u64 + 8) != self.hi
            || r32(self.at + self.cap as u64 + 4) != self.lo
        {
            w32(self.at + self.cap as u64 + 8, self.hi);
            w32(self.at + self.cap as u64 + 4, self.lo);
        }
        if r32(self.at + self.cap as u64 + 8) != self.hi
            || r32(self.at + self.cap as u64 + 4) != self.lo
        {
            return Err(Error::NotFound);
        }
        w16(self.at + 4, self.command);
        if r16(self.at + 4) != self.command {
            return Err(Error::NotFound);
        }
        Ok(())
    }
}
struct Platform {
    control: [u16; 2],
    enable: [u16; 2],
    facs: u64,
    ranges: Vec<Range>,
    kernel: KernelPci,
    ioapics: Vec<IoApic>,
    hpet: u64,
    hpet_config: u64,
    hpet_counter: u64,
    hpet_mask: u64,
    inventory: Vec<Presence>,
    framebuffer: Option<crate::framebuffer_io_binding::Binding>,
}
struct Presence {
    bdf: u16,
    at: u64,
    id: u32,
    class: u32,
    header: u8,
    routing: Option<u32>,
}
impl Presence {
    fn verify(&self) -> Result<(), Error> {
        if r32(self.at) != self.id
            || r32(self.at + 8) != self.class
            || r8(self.at + 14) != self.header
        {
            return Err(Error::NotFound);
        }
        if self
            .routing
            .is_some_and(|saved| r32(self.at + 0x18) & 0x00ffffff != saved)
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }
}
static PLATFORM: Mutex<Option<Platform>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);
pub(crate) struct Idle;
impl Drop for Idle {
    fn drop(&mut self) { BUSY.store(false, Ordering::Release); }
}
pub(crate) fn try_idle() -> Result<Idle, Error> {
    BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| Idle).map_err(|_| Error::Busy)
}
/// Boot-only binding; GOP supplies a surface span, never a probed BAR size.
pub(crate) fn bind_framebuffer(fb: bootinfo::Framebuffer) -> Result<u16, Error> {
    let required = u64::from(fb.stride).checked_mul(u64::from(fb.height))
        .and_then(|n| n.checked_mul(4)).ok_or(Error::OutOfRange)?;
    if fb.width == 0 || fb.stride < fb.width || required == 0 || required > fb.size { return Err(Error::InvalidArgs); }
    let mut slot = PLATFORM.try_lock().ok_or(Error::Busy)?;
    let p = slot.as_mut().ok_or(Error::NotFound)?;
    let functions: Vec<_> = p.inventory.iter().map(|f| crate::framebuffer_io_binding::Function {
        bdf: f.bdf, id: f.id, class: f.class, header: f.header,
    }).collect();
    let root = p.ranges.iter().map(|r| r.ecam.start_bus).min().ok_or(Error::NotFound)?;
    let binding = crate::framebuffer_io_binding::Binding::capture(&functions, root, fb.base, fb.size,
        &|bdf, at, width| p.read_configuration(bdf, at, width))?;
    let bdf = binding.bdf();
    p.framebuffer = Some(binding);
    Ok(bdf)
}
pub(crate) fn validate_framebuffer_release() -> Result<(), Error> {
    // Caller reserved BUSY before this readonly validation, excluding a CPU/S3
    // checkpoint. SERIAL is acquired only after all potentially failing reads.
    if !BUSY.load(Ordering::Acquire) { return Err(Error::Busy); }
    let slot = PLATFORM.try_lock().ok_or(Error::Busy)?;
    let p = slot.as_ref().ok_or(Error::NotFound)?;
    p.framebuffer.as_ref().ok_or(Error::NotFound)?
        .verify(&|bdf, at, width| p.read_configuration(bdf, at, width))
}
static CONSUMED_RECOVERY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
fn r8(at: u64) -> u8 {
    unsafe { (at as *const u8).read_volatile() }
}
fn r16(at: u64) -> u16 {
    unsafe { (at as *const u16).read_volatile() }
}
fn r32(at: u64) -> u32 {
    unsafe { (at as *const u32).read_volatile() }
}
fn r64(at: u64) -> u64 {
    unsafe { (at as *const u64).read_volatile() }
}
fn w16(at: u64, v: u16) {
    unsafe { (at as *mut u16).write_volatile(v) }
}
fn w32(at: u64, v: u32) {
    unsafe { (at as *mut u32).write_volatile(v) }
}
fn w64(at: u64, v: u64) {
    unsafe { (at as *mut u64).write_volatile(v) }
}
fn in16(port: u16) -> u16 {
    unsafe { Port::<u16>::new(port).read() }
}
fn cmos(index: u8) -> u8 {
    unsafe {
        Port::<u8>::new(0x70).write(index);
        Port::<u8>::new(0x71).read()
    }
}
fn has_pcie(at: u64) -> Result<bool, Error> {
    // Conventional AMD host/dummy functions can mirror their first 256 bytes
    // throughout ECAM. They have no PCIe extended capability space at all.
    if r16(at + 6) & 0x10 == 0 {
        return Ok(false);
    }
    let mut cap = r8(at + 0x34) as u16;
    let mut seen = 0u64;
    let mut pcie = false;
    while cap != 0 {
        if !(0x40..=0xfc).contains(&cap) || cap & 3 != 0 || seen & (1u64 << (cap / 4)) != 0 {
            return Err(Error::InvalidArgs);
        }
        seen |= 1u64 << (cap / 4);
        pcie |= r8(at + cap as u64) == 0x10;
        cap = r8(at + cap as u64 + 1) as u16;
    }
    Ok(pcie)
}
fn u32_at(b: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        b.get(at..at + 4)
            .ok_or(Error::InvalidArgs)?
            .try_into()
            .unwrap(),
    ))
}
fn u64_at(b: &[u8], at: usize) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(
        b.get(at..at + 8)
            .ok_or(Error::InvalidArgs)?
            .try_into()
            .unwrap(),
    ))
}
fn io_block(b: &[u8], legacy: usize, extended: usize, width: u8) -> Result<u16, Error> {
    let old = u32_at(b, legacy)? as u64;
    let address = if b.len() >= extended + 12 && u64_at(b, extended + 4)? != 0 {
        if b[extended] != Gas::IO
            || b[extended + 1] != width
            || b[extended + 2] != 0
            || ![0, if width == 32 { 3 } else { 2 }].contains(&b[extended + 3])
        {
            return Err(Error::NotFound);
        }
        let address = u64_at(b, extended + 4)?;
        if old != 0 && old != address {
            return Err(Error::InvalidArgs);
        }
        address
    } else {
        old
    };
    if address > 65535 - u64::from(width / 8) + 1 || address & 1 != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(address as u16)
}
fn parse(acpi: &Acpi) -> Result<Platform, Error> {
    // Unrelated Intel/Mac platforms keep their normal boot path unchanged.
    let owner = iommu::kernel_owned_bdf().ok_or(Error::NotFound)?;
    let table = acpi
        .fadt
        .as_ref()
        .filter(|t| t.checksum_ok)
        .ok_or(Error::NotFound)?;
    let f = table.bytes;
    if f.len() < 116 || f[88] != 4 || f[89] != 2 || u32_at(f, 112)? & (1 << 20) != 0 {
        return Err(Error::NotFound);
    }
    let control = [io_block(f, 64, 172, 16)?, io_block(f, 68, 184, 16)?];
    let status = [io_block(f, 56, 148, 32)?, io_block(f, 60, 160, 32)?];
    if control[0] == 0 || status[0] == 0 {
        return Err(Error::NotFound);
    }
    let enable = [
        status[0] + 2,
        if status[1] != 0 { status[1] + 2 } else { 0 },
    ];
    let facs = acpi
        .regions
        .iter()
        .find(|&&(at, len, writable)| {
            writable && len >= 64 && r32(mem::virt(at)) == u32::from_le_bytes(*b"FACS")
        })
        .map(|&(at, _, _)| mem::virt(at))
        .ok_or(Error::NotFound)?;
    let mut ranges = Vec::new();
    for ecam in acpi
        .mcfg
        .as_ref()
        .filter(|t| t.checksum_ok)
        .and_then(|t| acpi::mcfg::ranges(t).ok())
        .ok_or(Error::NotFound)?
    {
        if ecam.segment != 0 || ecam.start_bus > ecam.end_bus || ecam.base & 0xfffff != 0 {
            return Err(Error::NotFound);
        }
        ranges.push(Range {
            ecam,
            at: mem::map_mmio(
                ecam.base,
                (ecam.end_bus as u64 - ecam.start_bus as u64 + 1) << 20,
            ),
        });
    }
    let ivrs =
        Ivrs::parse(acpi.ivrs.as_ref().ok_or(Error::NotFound)?).map_err(|_| Error::InvalidArgs)?;
    let h = ivrs
        .blocks()
        .filter_map(|b| match b {
            Ok(Block::Hardware(h)) => Some(h),
            _ => None,
        })
        .next()
        .ok_or(Error::NotFound)?;
    if h.segment != 0
        || h.bdf >> 8 != 0
        || owner != h.bdf
        || !(0x40..=0xf4).contains(&h.capability)
        || h.capability & 3 != 0
    {
        return Err(Error::NotFound);
    }
    let at = ranges
        .iter()
        .find_map(|r| {
            r.ecam
                .function(0, (h.bdf >> 3 & 31) as u8, (h.bdf & 7) as u8)
                .map(|p| r.at + p - r.ecam.base)
        })
        .ok_or(Error::NotFound)?;
    let id = r32(at);
    if !cpu::Features::detect().hypervisor && (id != 0x16461022 || h.bdf != 2) {
        return Err(Error::NotFound);
    }
    let mut kernel = KernelPci {
        at,
        bdf: h.bdf,
        id,
        cap: h.capability,
        base: h.base,
        command: 0,
        lo: 0,
        hi: 0,
        pm: None,
        ht_msi: None,
        cap_head: 0,
        cap_headers: [(0, 0); 48],
        cap_count: 0,
    };
    kernel.snapshot()?;
    let mut ioapics = Vec::new();
    for entry in Madt::parse(&acpi.madt)
        .map_err(|_| Error::InvalidArgs)?
        .entries()
        .flatten()
    {
        if let Entry::IoApic { address, .. } = entry {
            let at = mem::map_mmio(address as u64, 0x20);
            let mut io = IoApic {
                at,
                id: 0,
                entries: Vec::new(),
            };
            let count = ((io.read(1) >> 16) & 255) as usize + 1;
            io.entries.resize(count, 0);
            io.capture()?;
            ioapics.push(io);
        }
    }
    let hp = acpi
        .hpet
        .as_ref()
        .and_then(|t| acpi::hpet::Hpet::parse(t).ok())
        .ok_or(Error::NotFound)?;
    if hp.base.space != Gas::MEMORY || hp.base.address == 0 || hp.base.address & 4095 != 0 {
        return Err(Error::NotFound);
    }
    let hpet = mem::map_mmio(hp.base.address, 4096);
    let hpet_mask = if r64(hpet) & (1 << 13) != 0 {
        u64::MAX
    } else {
        u32::MAX as u64
    };
    let mut platform = Platform {
        control,
        enable,
        facs,
        ranges,
        kernel,
        ioapics,
        hpet,
        hpet_config: 0,
        hpet_counter: 0,
        hpet_mask,
        inventory: Vec::new(),
        framebuffer: None,
    };
    let mut inventory = Vec::new();
    platform.functions(|bdf, at| {
        let header = r8(at + 14);
        inventory.push(Presence {
            bdf,
            at,
            id: r32(at),
            class: r32(at + 8),
            header,
            routing: if header & 0x7f == 1 {
                Some(r32(at + 0x18) & 0x00ffffff)
            } else {
                None
            },
        });
        Ok(())
    })?;
    inventory.sort_unstable_by_key(|p| p.bdf);
    if inventory.windows(2).any(|w| w[0].bdf == w[1].bdf) {
        return Err(Error::InvalidArgs);
    }
    platform.inventory = inventory;
    Ok(platform)
}
pub fn configure(acpi: &Acpi) {
    super::fch::configure(acpi);
    match parse(acpi) {
        Ok(p) => {
            crate::println!(
                "pm: private platform ready, AMDVI {:04x}, PM1 {:#x}/{:#x}, {} IOAPICs",
                p.kernel.bdf,
                p.control[0],
                p.control[1],
                p.ioapics.len()
            );
            *PLATFORM.lock() = Some(p);
        }
        Err(e) => crate::println!("pm: private platform unavailable {e:?}"),
    }
}
impl Platform {
    fn read_configuration(&self, bdf: u16, offset: u16, width: u8) -> Result<u32, Error> {
        if !matches!(width, 1 | 2 | 4) || offset as u32 + width as u32 > 4096
            || offset % u16::from(width) != 0 { return Err(Error::InvalidArgs); }
        let index = self.inventory.binary_search_by_key(&bdf, |f| f.bdf).map_err(|_| Error::NotFound)?;
        let at = self.inventory[index].at + u64::from(offset);
        Ok(match width { 1 => u32::from(r8(at)), 2 => u32::from(r16(at)), _ => r32(at) })
    }
    fn functions(&self, mut visit: impl FnMut(u16, u64) -> Result<(), Error>) -> Result<(), Error> {
        for range in &self.ranges {
            for bus in range.ecam.start_bus..=range.ecam.end_bus {
                for dev in 0..32u16 {
                    for function in 0..8u16 {
                        let bdf = (bus as u16) << 8 | dev << 3 | function;
                        let at = range.at
                            + ((bus as u64 - range.ecam.start_bus as u64) << 20
                                | u64::from(dev) << 15
                                | u64::from(function) << 12);
                        if r16(at) != 0xffff {
                            visit(bdf, at)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn preflight(&mut self, request: &Request) -> Result<(), Error> {
        request.validate(time::now_ns())?;
        // Monotonic time excludes S3. An old timestamp can look future after
        // wake even though its RTC alarm already fired; never enter twice on
        // that recovery token. Abort and a fresh arm are required after entry.
        if request.earliest_fire_ns <= CONSUMED_RECOVERY.load(Ordering::Acquire) {
            return Err(Error::Busy);
        }
        for i in 0..2 {
            if self.control[i] == 0 {
                if (if i == 0 {
                    request.pm1a_sleep_value
                } else {
                    request.pm1b_sleep_value
                }) != 0
                {
                    return Err(Error::InvalidArgs);
                }
            } else {
                abi::validate_control(
                    in16(self.control[i]),
                    if i == 0 {
                        request.pm1a_sleep_value
                    } else {
                        request.pm1b_sleep_value
                    },
                )?;
            }
        }
        if r32(self.facs + 12) as u64 != pm::wake_vector_address().ok_or(Error::NotFound)?
            || r64(self.facs + 24) != 0
            || (r8(self.facs + 32) >= 1 && r32(self.facs + 36) & 1 != 0)
        {
            return Err(Error::InvalidArgs);
        }
        for port in self.enable {
            if port != 0 && in16(port) & 0x400 == 0 {
                return Err(Error::Busy);
            }
        }
        // Kernel's bootstrap RTC reader establishes NMI unmasked; the private
        // AML owner uses the same tracked policy and pauses RTC access for us.
        if cmos(0xb) & 0xf0 != 0x20 {
            return Err(Error::Busy);
        }
        self.kernel.snapshot()?;
        // LPC's immutable BME is a fabric capability, not an engine idle bit.
        // Only its exact kernel owner may substitute the independently checked
        // unused-8237/request-gate/ROM/eSPI policy. No generic PCI exemption.
        super::fch::check()?;
        for entry in &mut self.inventory {
            // Identity/layout remain boot-derived; routing is captured after
            // pcid Freeze, before entry. No new requester allocation is allowed.
            if r32(entry.at) != entry.id
                || r32(entry.at + 8) != entry.class
                || r8(entry.at + 14) != entry.header
            {
                return Err(Error::NotFound);
            }
            if entry.routing.is_some() {
                entry.routing = Some(r32(entry.at + 0x18) & 0x00ffffff);
            }
        }
        let owner = self.kernel.bdf;
        let lpc_owner = pm::platform_owned_bdf();
        self.functions(|bdf, at| {
            if self
                .inventory
                .binary_search_by_key(&bdf, |p| p.bdf)
                .is_err()
            {
                return Err(Error::NotFound);
            }
            if bdf != owner && Some(bdf) != lpc_owner && r16(at + 4) & 4 != 0 {
                crate::println!("pm: active PCI bus master {bdf:04x}");
                return Err(Error::Busy);
            }
            if has_pcie(at)? {
                abi::check_extended_caps(|off| r32(at + off as u64), |off| r16(at + off as u64))
            } else {
                Ok(())
            }
        })?;
        for io in &mut self.ioapics {
            io.capture()?;
        }
        request.validate(time::now_ns())?;
        Ok(())
    }
    fn resume_bus_masters_off(&self) -> Result<(), Error> {
        // A bridge reset can hide a retained leaf from a present-only scan.
        // Refuse readiness unless the entire old requester/routing inventory
        // is still reachable. pcid, not this module, owns bridge restoration.
        for entry in &self.inventory {
            entry.verify()?;
        }
        let lpc_owner = pm::platform_owned_bdf();
        self.functions(|bdf, at| {
            if bdf != self.kernel.bdf && Some(bdf) != lpc_owner {
                let command = r16(at + 4);
                if command & 4 != 0 {
                    w16(at + 4, command & !4);
                }
                if r16(at + 4) & 4 != 0 {
                    return Err(Error::Busy);
                }
            }
            if self
                .inventory
                .binary_search_by_key(&bdf, |p| p.bdf)
                .is_err()
            {
                return Err(Error::NotFound);
            }
            Ok(())
        })
    }
    fn save_hpet(&mut self) -> Result<(), Error> {
        self.hpet_config = r64(self.hpet + 0x10);
        self.hpet_counter = r64(self.hpet + 0xf0) & self.hpet_mask;
        if self.hpet_config & 3 != 1 {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn restore_hpet(&self) -> Result<(), Error> {
        w64(self.hpet + 0x10, 0);
        let timers = ((r64(self.hpet) >> 8) & 31) + 1;
        for i in 0..timers {
            let at = self.hpet + 0x100 + i * 0x20;
            w64(at, r64(at) & !4);
        }
        w64(self.hpet + 0xf0, self.hpet_counter);
        w64(self.hpet + 0x10, self.hpet_config);
        if r64(self.hpet + 0x10) & 3 != self.hpet_config & 3 {
            return Err(Error::NotFound);
        }
        let before = r64(self.hpet + 0xf0) & self.hpet_mask;
        time::delay_us(20);
        if before == r64(self.hpet + 0xf0) & self.hpet_mask {
            return Err(Error::TimedOut);
        }
        Ok(())
    }
}
#[cfg(not(feature="pm-no-sleep-write"))]
unsafe extern "C" fn enter(arg: u64) -> u64 {
    let args = unsafe { &*(arg as *const Final) };
    if args.request.validate(time::now_ns()).is_err() {
        return 0;
    }
    unsafe {
        mark(0x40);
        asm!("wbinvd", options(nostack));
        Port::<u16>::new(args.control[0]).write(args.request.pm1a_sleep_value as u16);
        mark(0x41);
        if args.control[1] != 0 {
            Port::<u16>::new(args.control[1]).write(args.request.pm1b_sleep_value as u16);
        }
    }
    // A real firmware wake restores the checkpoint instead of returning here.
    // A controller that ignored SLP_EN gets a bounded chance to enter S3.
    let deadline = time::now_ns() + 100_000_000;
    while time::now_ns() < deadline {
        core::hint::spin_loop();
    }
    0
}
/// Private diagnostic selector. Its successful callback performs only the
/// final cache flush; the normal SLP_EN stores are not compiled in this path.
#[cfg(feature="pm-no-sleep-write")]
#[inline(never)]
unsafe extern "C" fn enter(arg:u64)->u64 {
    let args=unsafe{&*(arg as *const Final)};
    unsafe{no_write_at(args,time::now_ns())}
}
#[cfg(feature="pm-no-sleep-write")]
#[inline(always)]
unsafe fn no_write_at(args:&Final,now:u64)->u64 {
    if args.request.validate(now).is_err() {return 0;}
    unsafe{asm!("wbinvd",options(nostack));}
    args.no_write_completed.store(true,Ordering::Release);
    0
}
struct Final {
    request: Request,
    #[cfg(not(feature="pm-no-sleep-write"))]
    control: [u16; 2],
    #[cfg(feature="pm-no-sleep-write")]
    no_write_completed:AtomicBool,
}
#[inline(always)]
fn mark(_code: u8) {
    #[cfg(feature = "pm-probe")]
    pm::probe_mark(_code);
}
fn fail_stop(stage: &str, error: Error) -> ! {
    mark(0x7d);
    crate::log::emergency(format_args!(
        "pm: {stage} failed {error:?}; retaining parked CPUs, device gates and DMA backing"
    ));
    cpu::halt_forever()
}
pub fn system_suspend(request: Request) -> Result<u64, Error> {
    system_suspend_with(request, enter)
}
#[cfg(feature = "pm-platform-test")]
pub fn audit_no_sleep(request: Request) -> Result<u64, Error> {
    assert!(cpu::Features::detect().hypervisor);
    unsafe extern "C" fn no_sleep(_arg: u64) -> u64 {
        0
    }
    system_suspend_with(request, no_sleep)
}
#[cfg(all(feature="pm-platform-test",feature="pm-no-sleep-write"))]
pub fn audit_expired_no_write(request:Request)->Result<u64,Error> {
    assert!(cpu::Features::detect().hypervisor);
    unsafe extern "C" fn expired(arg:u64)->u64 {
        let args=unsafe{&*(arg as *const Final)};
        unsafe{no_write_at(args,args.request.earliest_fire_ns)}
    }
    system_suspend_with(request,expired)
}
fn system_suspend_with(
    request: Request,
    callback: unsafe extern "C" fn(u64) -> u64,
) -> Result<u64, Error> {
    if cpu::index() != 0 || x86_64::instructions::interrupts::are_enabled() {
        return Err(Error::InvalidArgs);
    }
    let _busy = try_idle()?;
    let mut slot = PLATFORM.lock();
    let p = slot.as_mut().ok_or(Error::NotFound)?;
    p.preflight(&request)?;
    if request.operation == abi::PREFLIGHT {
        return Ok(abi::KERNEL_READY);
    }
    #[cfg(feature="pm-no-sleep-write")]
    let fch_before=super::fch::diagnostic_snapshot();
    mark(0x10);
    pm::park_aps(time::now_ns() + 2_000_000_000)?;
    if let Err(error) = p.preflight(&request).and_then(|()| p.save_hpet()) {
        if let Err(abort) = pm::abort_park() {
            fail_stop("AP preflight rollback", abort);
        }
        return Err(error);
    }
    let vector = match pm::prepare_wake_vector() {
        Ok(v) => v,
        Err(error) => {
            if let Err(abort) = pm::abort_park() {
                fail_stop("wake preparation rollback", abort);
            }
            return Err(error);
        }
    };
    crate::println!(
        "pm: private entry ready, wake {vector:#x}, deadline {}",
        request.earliest_fire_ns
    );
    // From this point, uncertain restoration cannot return to userspace:
    // resuming a driver could free or reuse memory still reachable by DMA.
    CONSUMED_RECOVERY.store(request.earliest_fire_ns, Ordering::Release);
    mark(0x20);
    if let Err(error) = unsafe { iommu::suspend_for_pm() } {
        fail_stop("retained IOMMU stop", error);
    }
    mark(0x30);
    let final_args = Final {
        request,
        #[cfg(not(feature="pm-no-sleep-write"))]
        control: p.control,
        #[cfg(feature="pm-no-sleep-write")]
        no_write_completed:AtomicBool::new(false),
    };
    let resumed = match unsafe { pm::checkpoint_bsp(callback, &final_args as *const Final as u64) }
    {
        Ok(v) => v,
        Err(error) => fail_stop("BSP checkpoint", error),
    };
    if resumed {
        mark(0x6f);
        super::fch::restart_watchdog_after_wake();
    }
    // Firmware may have enabled a bus master. Clear it before restoring OS
    // translation, and keep every peripheral disabled for pcid's Restore.
    if let Err(error) = p.resume_bus_masters_off() {
        fail_stop("wake BME exclusion", error);
    }
    mark(0x71);
    if let Err(error) = p.kernel.restore() {
        fail_stop("AMDVI PCI restore", error);
    }
    for io in &p.ioapics {
        if let Err(error) = io.restore() {
            fail_stop("interrupt fabric restore", error);
        }
    }
    unsafe {
        Port::<u8>::new(0x21).write(0xff);
        Port::<u8>::new(0xa1).write(0xff);
    }
    // The retained eSPI owner requires its command IRQ masked before a fresh
    // firmware-wake query. No-sleep rollback keeps the stricter Owned state.
    mark(0x73);
    if let Err(error)=super::fch::resume(resumed) {
        fail_stop("LPC/eSPI wake proof",error);
    }
    mark(0x74);
    if let Err(error) = p.restore_hpet() {
        fail_stop("HPET restore", error);
    }
    if let Err(error)=p.resume_bus_masters_off() {
        fail_stop("final wake BME exclusion",error);
    }
    mark(0x76);
    if let Err(error) = unsafe { iommu::resume_for_pm() } {
        fail_stop("retained IOMMU restore", error);
    }
    mark(0x77);
    if resumed {
        // acpid owns this RTC exclusively and is paused across the syscall.
        // Keep monotonic time excluding S3, but resync wall time from battery
        // time before other CPUs can observe a stale Unix epoch.
        crate::linux::set_clock();
    }
    if resumed {
        if let Err(error) = unsafe { pm::resume_aps(time::now_ns() + 5_000_000_000) } {
            fail_stop("retained AP restart", error);
        }
        pm::release_aps();
    } else if let Err(error) = pm::abort_park() {
        fail_stop("no-sleep AP release", error);
    }
    mark(0x78);
    // AP release must complete before the coordinator can restore MSI routes.
    if let Err(error) = pm::wait_for_running(time::now_ns() + 2_000_000_000) {
        fail_stop("AP running acknowledgement", error);
    }
    smp::ipi_check();
    #[cfg(feature="pm-no-sleep-write")]
    {
        let completed=final_args.no_write_completed.load(Ordering::Acquire);
        crate::println!("pm: no-final-SLP_EN diagnostic: flush_completed={completed}, resumed={resumed}; kernel owners/CPUs restored");
        crate::println!("pm: read-only FCH before {fch_before:x?}; restored {:x?}",super::fch::diagnostic_snapshot());
        // The receipt is checked only after the ordinary restoration proof.
        // It grants no early authority; expiry cannot pass this diagnostic.
        if !completed {return Err(Error::TimedOut);}
        if resumed {return Err(Error::InvalidArgs);}
    }
    mark(if resumed { 0x7f } else { 0x43 });
    crate::println!("pm: private return, resumed={resumed}, kernel ready, peripheral BME off");
    Ok(abi::KERNEL_READY | if resumed { abi::RESUMED } else { 0 })
}
