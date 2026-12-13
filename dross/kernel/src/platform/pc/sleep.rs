//! Legacy S3: the existing private x86 request, one CPU, FACS32, PIC and PIT.
//! The system-capability holder owns driver freeze, AML and the recovery RTC.
//! Never infer a wake from WAK_STS, an expired alarm or SLP_EN returning.
mod crusoe;
use crusoe::Registers;
use super::{firmware::Acpi, multiboot::{Info, kind}};
use crate::{cpu, mem, time};
use core::{arch::{asm, global_asm}, ptr};
use dross_abi::{Error, pm::x86 as abi};
use spin::Mutex;

// Outside the IVT/BDA/low BIOS scratch and below the EBDA. The whole first MiB
// is withheld from the frame allocator; verify this exact page before using it.
const WAKE: u64 = 0x70000;
global_asm!(include_str!("wake.S"), wake = const WAKE, direct = const dross_abi::layout::DIRECT_MAP, options(att_syntax));
unsafe extern "C" {
    static pc_wake_start: u8;
    static pc_wake_end: u8;
    static mut pc_s3_ticks: u64;
    fn pc_s3_enter(control: u32, value: u32);
}

struct Machine {
    facs: usize,
    control: u16,
    event: u16,
    slp_typ: u16,
    sony: bool,
    ids: [u32; 256],
    consumed: u64,
}
static MACHINE: Mutex<Option<Machine>> = Mutex::new(None);
pub fn vector() -> u64 { if MACHINE.lock().is_some() { WAKE } else { 0 } }
pub fn overlaps_wake_page(start: u64, end: u64) -> bool {
    start < WAKE + 4096 && end > WAKE && vector() != 0
}

// Configuration mechanism 1. The whole address/data pair belongs to pcid/acpid
// in service time; IF is clear on this one CPU. Restore CF8 even on a refusal
// so an interrupted user port pair observes exactly its original selector.
fn inl(port: u16) -> u32 {
    let word;
    unsafe { asm!("in eax, dx", in("dx") port, out("eax") word, options(nomem, nostack, preserves_flags)); }
    word
}
fn pci(bdf: usize, offset: u8) -> u32 {
    unsafe {
        let was = inl(0xcf8);
        cpu::outl(0xcf8, 0x8000_0000 | (bdf as u32) << 8 | u32::from(offset));
        let value = inl(0xcfc);
        cpu::outl(0xcf8, was);
        value
    }
}

// Construct/use only within the exact physical Sony profile. During a private
// ENTER pcid and acpid are parked; the sole CPU runs with IF clear.
struct SonyVnb;
impl Registers for SonyVnb {
    fn config(&mut self) -> Option<crusoe::Config> {
        if pci(0, 0) != 0x0395_1279 || pci(0, 8) >> 8 != 0x060000 || pci(0, 0xc) >> 16 & 0x7f != 0 {
            return None;
        }
        Some(crusoe::Config { pm: pci(0, 0x78), addr_mask: pci(0, 0xf0), data_ctl: pci(0, 0xf4) })
    }
    fn read_pm2(&mut self) -> u8 { unsafe { cpu::inb(crusoe::PM2) } }
    fn write_pm2(&mut self, value: u8) { unsafe { cpu::outb(crusoe::PM2, value) }; }
}
fn vnb_refusal(refused: crusoe::Refusal) -> Error {
    use crusoe::Refusal::*;
    match refused {
        Config(cfg) => crate::log_ring::queued_kernel_line(format_args!("pm: refused VNB config {cfg:x?}")),
        InitialByte(byte) => crate::log_ring::queued_kernel_line(format_args!("pm: PM2 not idle: {byte:#04x}")),
        NotLatched => crate::log_ring::queued_kernel_line(format_args!("pm: ARB_DIS did not latch")),
    }
    Error::NotSupported
}

impl Machine {
    fn detect(acpi: &Acpi, info: &Info) -> Option<Self> {
        let features = cpu::Features::detect();
        // Only the C1MSX R0248E0 tables or our vaio-vm's PIIX4 firmware.
        let mut tables = acpi.tables();
        let (_, ft) = tables.find(|(_, t)| t.header.signature == *b"FACP" && t.checksum_ok)?;
        let f = acpi::fadt::Fadt::parse(ft).ok()?;
        let (_, dsdt) = acpi.tables().find(|(p, t)| *p == f.dsdt && t.header.signature == *b"DSDT" && t.checksum_ok)?;
        let facs = u32::from_le_bytes(ft.bytes.get(36..40)?.try_into().ok()?) as u64;
        let sony = features.vendor == *b"GenuineTMx86" && !features.hypervisor && features.family == 5 && features.model == 4
            && ft.bytes == include_bytes!("../../../../acpi/tests/vaio-c1msx/FACP")
            && dsdt.bytes == include_bytes!("../../../../acpi/tests/vaio-c1msx/DSDT");
        let piix = features.hypervisor && ft.bytes.get(10..16)? == b"BOCHS "
            && pci(0, 0) == 0x1237_8086 && pci(0xb, 0) == 0x7113_8086;
        if !(sony || piix) || !features.msr || !features.pse || !features.tsc
            || f.pm1b_control != 0 || f.pm1_event_length != 4 || ft.bytes.get(89) != Some(&2)
            || f.sci_irq != 9 || ft.bytes.get(60..64)? != [0; 4] {
            return None;
        }
        let (event, control) = (u16::try_from(f.pm1a_event).ok()?, u16::try_from(f.pm1a_control).ok()?);
        if event == 0 || event > 0xfffa || control == 0 || event & 1 != 0 || control & 1 != 0
            || piix && ![(0x600, 0x604), (0xb000, 0xb004)].contains(&(event, control)) {
            return None;
        }
        // On the Sony the verified constant package is (3,3); for the PIIX PM
        // model the S3 encoding is 1. The AML service must have prepared it.
        let slp_typ = if sony { 3 } else { 1 };
        if sony {
            // This exact FADT has a legacy one-byte PM2 block. A firmware
            // declaration alone does not prove that the VNB decodes it.
            let cfg = SonyVnb.config();
            let Some(cfg) = cfg else {
                crate::println!("pm: Sony S3 refused: no matching TM5800 VNB");
                return None;
            };
            crate::println!("pm: Sony VNB 78={:#010x} F0={:#010x} F4={:#010x} PM1a={control:#06x}",
                cfg.pm, cfg.addr_mask, cfg.data_ctl);
            if ft.bytes.get(72..76)? != u32::from(crusoe::PM2).to_le_bytes() || ft.bytes.get(90) != Some(&1)
                || !cfg.permits(control, 0x2000 | slp_typ << 10) {
                crate::println!("pm: Sony S3 refused: PM2 decode/ownership or STR snooper mismatch");
                return None;
            }
        }
        let (_, len, _) = *acpi.regions.iter().find(|&&(p, len, w)| p == facs && len == 64 && w)?;
        if facs < 0x100000 || facs & 63 != 0 || !crate::paging::direct_mapped(facs, len)
            || sony && facs + len > 0x07000000
            || info.memory().any(|(p, n, k)| k == kind::AVAILABLE && facs < p.saturating_add(n) && p < facs + len) {
            return None;
        }
        let mut free = false;
        for (p, n, k) in info.memory() {
            if p < WAKE + 4096 && p.saturating_add(n) > WAKE {
                if k != kind::AVAILABLE || p > WAKE || p.saturating_add(n) < WAKE + 4096 { return None }
                free = true;
            }
        }
        info.reserved(|p, n| {
            if p < WAKE + 4096 && p.saturating_add(n) > WAKE { free = false }
        });
        let ebda = u64::from(unsafe { ptr::read_volatile(mem::virt(0x40e) as *const u16) }) << 4;
        if !free || !(WAKE + 4096..=0xa0000).contains(&ebda) || template().len() > 4096 {
            return None;
        }
        Some(Self { facs: mem::virt(facs) as usize, event, control, slp_typ, sony,
            ids: core::array::from_fn(|i| pci(i, 0)), consumed: 0 })
    }

    fn stopped(&self) -> Result<(), Error> {
        for (bdf, &id) in self.ids.iter().enumerate() {
            if pci(bdf, 0) != id { return Err(Error::NotFound) }
            if id as u16 == 0xffff { continue }
            let header = (pci(bdf, 0xc) >> 16) as u8 & 0x7f;
            // TM5500/TM5800 BIOS Programmer's Guide §2.3.1, PCICMD bit 2:
            // hardwired one on the processor's own host bridge, not an endpoint.
            let command = pci(bdf, 4) as u16;
            let fixed_host = self.sony && bdf == 0 && id == 0x0395_1279
                && header == 0 && pci(bdf, 8) >> 8 == 0x060000;
            if command == 0xffff || (command & 4 != 0) != fixed_host {
                crate::log_ring::queued_kernel_line(format_args!("pm: bus master still enabled at 00:{:02x}.{}", bdf >> 3, bdf & 7));
                return Err(Error::Busy);
            }
            if header == 0 { continue }
            // The VAIO has one unused Ricoh socket. BIOS may have assigned it
            // a forwarding range even when nothing is plugged in. Match pcid's
            // bounded policy; do not exempt the bridge's own Command.BME.
            if header != 2 || id != 0x0475_1180 { return Err(Error::NotSupported) }
            let buses = pci(bdf, 0x18);
            let (first, last) = ((buses >> 8) as u8, (buses >> 16) as u8);
            if (first, last) == (0, 0) { continue }
            if buses as u8 != 0 || first == 0 || last < first || last - first >= 8 {
                return Err(Error::NotSupported);
            }
            for bus in first..=last {
                for function in 0..256 {
                    if pci((usize::from(bus) << 8) | function, 0) as u16 != 0xffff { return Err(Error::Busy) }
                }
            }
        }
        Ok(())
    }

    fn preflight(&self, r: &abi::Request) -> Result<(), Error> {
        r.validate(time::now_ns())?;
        // Mutable firmware fields, not the boot-time contents. PC uses only
        // the 32-bit real-mode vector, never a long-mode wake request.
        let d = |off: usize| unsafe { ptr::read_volatile((self.facs + off) as *const u32) };
        if d(0) != u32::from_le_bytes(*b"FACS") || d(4) != 64 || d(12) != WAKE as u32
            || d(24) != 0 || d(28) != 0 || d(32) as u8 >= 1 && d(36) & 1 != 0
            || r.pm1b_sleep_value != 0 { return Err(Error::InvalidArgs) }
        if self.sony {
            crusoe::check(&mut SonyVnb, self.control, r.pm1a_sleep_value as u16).map_err(vnb_refusal)?;
        }
        let live = unsafe { cpu::inw(self.control) };
        abi::validate_control(live, r.pm1a_sleep_value)?;
        if live >> 10 & 7 != self.slp_typ { return Err(Error::InvalidArgs) }
        if unsafe { cpu::inw(self.event + 2) & (1 << 10) == 0 || cpu::inw(self.event) & (1 << 10 | 1 << 15) != 0 } {
            return Err(Error::Busy);
        }
        // The shared RTC owner has paused its access and kept boot's NMI policy.
        unsafe { cpu::outb(0x70, 0xb) };
        if unsafe { cpu::inb(0x71) } & 0xf0 != 0x20 { return Err(Error::Busy) }
        self.stopped()?;
        r.validate(time::now_ns())
    }
}

pub fn configure(tables: &Acpi, info: &Info) {
    *MACHINE.lock() = Machine::detect(tables, info);
    crate::println!("pm: private i586 S3 FACS wake vector {:#x}", vector());
}
fn template() -> &'static [u8] {
    let start = &raw const pc_wake_start;
    let len = (&raw const pc_wake_end as usize) - start as usize;
    unsafe { core::slice::from_raw_parts(start, len) }
}
pub fn system_suspend_wire(payload: &[u8]) -> Result<u64, Error> {
    let r = abi::Request::decode(payload)?;
    r.validate_shape()?;
    let flags: u32;
    unsafe { asm!("pushfd", "pop {}", out(reg) flags, options(preserves_flags)) };
    if flags & 0x200 != 0 { return Err(Error::InvalidArgs) }
    let mut guard = MACHINE.try_lock().ok_or(Error::Busy)?;
    let m = guard.as_mut().ok_or(Error::NotFound)?;
    if r.earliest_fire_ns <= m.consumed { return Err(Error::Busy) }
    let refusal = |e| if r.flags & abi::REPORT_PRE_ENTRY_REFUSAL != 0 { Ok(abi::PRE_ENTRY_REFUSED) } else { Err(e) };
    if let Err(e) = m.preflight(&r) {
        return refusal(e);
    }
    if r.operation == abi::PREFLIGHT { return Ok(abi::KERNEL_READY) }
    // Preserve even an interrupted pcid selector/data pair over firmware.
    let cf8 = inl(0xcf8);
    let rtc = time::rtc_before_sleep();
    let arbiter = if m.sony {
        match crusoe::arm(&mut SonyVnb, m.control, r.pm1a_sleep_value as u16) {
            Ok(held) => Some(held),
            Err(crusoe::ArmError::Refused(why)) => return refusal(vnb_refusal(why)),
            Err(crusoe::ArmError::Uncertain) => cpu::halt_forever(),
        }
    } else { None };
    if let Err(e) = r.validate(time::now_ns()) {
        if arbiter.is_some_and(|held| !held.restore(&mut SonyVnb)) { cpu::halt_forever() }
        return refusal(e);
    }
    m.consumed = r.earliest_fire_ns;
    // No further fallible operation or scheduling point before SLP_EN. The
    // WBINVD in the assembly orders the trampoline, CPU state and shared FACS.
    unsafe {
        ptr::copy_nonoverlapping(template().as_ptr(), mem::virt(WAKE) as *mut u8, template().len());
        pc_s3_enter(u32::from(m.control), r.pm1a_sleep_value as u32);
    }
    // FACS wake is the *only* way pc_s3_enter returns. Keep IF clear until
    // every kernel owner has its state back; never report a partial restore.
    unsafe { cpu::outl(0xcf8, cf8) };
    // Do not release a firmware-started master. Restore the arbiter before
    // other kernel owners, interrupts or even the first driver can run.
    if let Some(held) = arbiter {
        if m.stopped().is_err() || !held.restore(&mut SonyVnb) { cpu::halt_forever() }
    }
    // The currently retained stack, GDT/IDT/TR, TLS, CR0/3/4 and x87 have
    // already been restored. Use the recoverable MSR accessor (some early
    // x86 CPUs truncate WRMSR(TSC)); never admit a backward or bogus clock.
    let ticks = unsafe { ptr::read_volatile(&raw const pc_s3_ticks) };
    if !unsafe { cpu::try_wrmsr(0x10, ticks) }
        || cpu::rdtsc().checked_sub(ticks).is_none_or(|t| t > time::tick_hz()) {
        cpu::halt_forever()
    }
    if (!m.sony && m.stopped().is_err()) || !super::cpufreq::resume_window() || !crate::irq::resume() {
        cpu::halt_forever()
    }
    crate::pit::resume();
    time::resume_clock(rtc); // CMOS reads also reinstate the unmasked NMI policy.
    Ok(abi::KERNEL_READY | abi::RESUMED)
}
