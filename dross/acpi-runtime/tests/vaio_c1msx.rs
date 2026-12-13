//! The Sony VAIO PCG-C1MSX's own DSDT and FADT (BIOS R0248E0, exported from its Windows XP; acpi/tests/vaio-c1msx)
//! run through the real interpreter, as acpid on that machine uses it.
//!
//! What is modelled, not measured: the embedded controller's registers (values a C1MSX on AC with a charging
//! battery could show), the PCI functions' configuration (only what the AML reads), and the BIOS's SMI mailbox at
//! 0x06efcb38/port 0x8084, whose commands are guessed from how the AML uses them (0xc2 reads an EC register, 0xc3
//! writes one; the brightness conversions 0xc6/0xc7 are made up). The RSDP and the RSDT's own address were not
//! exported, and neither was the RSDT's second table (at 0x06efbf06): a Simple Boot Flag table stands in for it.
//!
//! Run with `--nocapture` to see each step's outcome.
use acpi_runtime::links;
use acpi_runtime::resources::{self, Resource};
use acpi_runtime::{Arg, Host, InterruptHandler, NOT_FOUND, PciAddress, Result, Runtime, Value};
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::{CString, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

const RSDP: u64 = 0x000f_6a40;
const FIRMWARE: u64 = 0x06ef_8000;
const DSDT: u64 = 0x06ef_86b1;
const FACP: u64 = 0x06ef_be82;
const SECOND: u64 = 0x06ef_bf06;
const RSDT: u64 = 0x06ef_c800;
const SMI0: u64 = 0x06ef_cb38;
const FACS: u64 = 0x06ef_cfc0;
const SMI_CMD: u16 = 0xb1;
const SMIC: u16 = 0x8084;
const PM1_STS: u16 = 0x8000;
const PM1_CNT: u16 = 0x8086;
const GPE0_STS: u16 = 0x8018;
const GPE0_EN: u16 = 0x8020;

// The real AML's EC register map (\_SB.PCI0.ISA.EC0.ECR).
const EC_BATTERY_PRESENT: u8 = 0x81; // BT1A bit 0, ACAT bit 2
const EC_LID: u8 = 0x82; // LIDS bit 2
const EC_B1ST: u8 = 0x84;
const EC_BRIT: u8 = 0x96;
const EC_SIRQ: u8 = 0x9b;
const EC_SLOB: u8 = 0x9c;
const EC_SHIB: u8 = 0x9d;
const EC_B1AB: u8 = 0xa2;
const EC_B1RT: u8 = 0xa4;
const EC_B1VO: u8 = 0xa6;
const EC_B1DC: u8 = 0xb0;
const EC_B1LF: u8 = 0xb2;
const EC_B1DV: u8 = 0xb4;
const EC_A1TP: u8 = 0xc0;
const EC_A1PT: u8 = 0xc4;
const EC_A1CT: u8 = 0xc6;

struct Memory {
    base: u64,
    bytes: Box<[UnsafeCell<u8>]>,
}

#[derive(Default)]
struct Pci {
    functions: BTreeMap<(u8, u8), [u8; 256]>,
    writes: Vec<(u8, u8, usize, u8, u32)>,
}

struct Vaio {
    memory: Vec<Memory>,
    io: Mutex<Box<[u8]>>,
    io_writes: Mutex<Vec<(u16, u8, u32)>>,
    ec: Mutex<[u8; 256]>,
    ec_accesses: AtomicU64,
    timeout_present_once: AtomicBool,
    queries: Mutex<VecDeque<u8>>,
    smis: Mutex<Vec<u8>>,
    pci: Mutex<Pci>,
    clock: AtomicU64,
    sci: Mutex<Option<(u32, InterruptHandler, usize)>>,
    buttons: AtomicU32,
    notifies: Mutex<Vec<(u32, u64)>>,
    logs: Mutex<Vec<(u32, String)>>,
}
// One interpreter owns this fake machine; uACPI writes the FACS and the SMI mailbox through raw pointers.
unsafe impl Sync for Vaio {}

fn checksum(table: &mut [u8], at: usize) {
    table[at] = 0;
    table[at] = 0u8.wrapping_sub(table.iter().fold(0u8, |sum, &v| sum.wrapping_add(v)));
}

fn machine() -> &'static Vaio {
    let mut firmware = vec![0u8; 0x8000];
    let mut place = |at: u64, bytes: &[u8]| {
        let offset = (at - FIRMWARE) as usize;
        firmware[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    place(DSDT, include_bytes!("../../acpi/tests/vaio-c1msx/DSDT"));
    place(FACP, include_bytes!("../../acpi/tests/vaio-c1msx/FACP"));
    place(FACS, include_bytes!("../../acpi/tests/vaio-c1msx/FACS"));
    let rsdt = include_bytes!("../../acpi/tests/vaio-c1msx/RSDT");
    assert_eq!(&rsdt[36..44], &[0x82, 0xbe, 0xef, 0x06, 0x06, 0xbf, 0xef, 0x06]);
    place(RSDT, rsdt);
    let mut boot = vec![0u8; 40];
    boot[..4].copy_from_slice(b"BOOT");
    boot[4..8].copy_from_slice(&40u32.to_le_bytes());
    boot[8] = 1;
    boot[10..16].copy_from_slice(b"SONY  ");
    boot[36] = 0x36;
    checksum(&mut boot, 9);
    place(SECOND, &boot);
    // A revision 0 root pointer is 20 bytes, but uACPI maps the 36 of a revision 2 one: the BIOS area behind it
    // is readable on the machine (acpid maps the pointer's whole page for this).
    let mut rsdp = vec![0u8; 36];
    rsdp[..8].copy_from_slice(b"RSD PTR ");
    rsdp[9..15].copy_from_slice(b"SONY  ");
    rsdp[16..20].copy_from_slice(&(RSDT as u32).to_le_bytes());
    checksum(&mut rsdp[..20], 8);
    let cells = |bytes: Vec<u8>| bytes.into_iter().map(UnsafeCell::new).collect::<Vec<_>>().into_boxed_slice();

    let mut ec = [0u8; 256];
    ec[EC_BATTERY_PRESENT as usize] = 0b101; // battery 1 in, on AC
    ec[EC_LID as usize] = 0b100; // lid open
    ec[EC_B1ST as usize] = 2; // charging
    ec[EC_SLOB as usize] = 0x80; // the SPIC at 0x1080, on IRQ 11
    ec[EC_SHIB as usize] = 0x10;
    ec[EC_SIRQ as usize] = 0x80;
    ec[EC_BRIT as usize] = 0x60;
    let mut word = |at: u8, value: u16| ec[at as usize..at as usize + 2].copy_from_slice(&value.to_le_bytes());
    word(EC_B1AB, 1500); // remaining, in 10 mWh
    word(EC_B1RT, 800); // charging at 800 mA
    word(EC_B1VO, 12000); // mV
    word(EC_B1DC, 2000);
    word(EC_B1LF, 1900);
    word(EC_B1DV, 11100);
    word(EC_A1TP, 55 << 8); // 55 C
    word(EC_A1PT, 70 << 8); // fan trip
    word(EC_A1CT, 95 << 8); // critical

    let mut pci = Pci::default();
    let mut function = |device: u8, vendor: u16, id: u16| {
        let mut config = [0u8; 256];
        config[..2].copy_from_slice(&vendor.to_le_bytes());
        config[2..4].copy_from_slice(&id.to_le_bytes());
        pci.functions.insert((device, 0), config);
    };
    function(0x00, 0x1279, 0x0395); // the Crusoe's north bridge
    function(0x07, 0x10b9, 0x1533); // ALi M1533 ISA bridge
    function(0x0c, 0x10c8, 0x0005); // video (placeholder identity)
    function(0x0f, 0x10b9, 0x5237); // USB2 (OHCI)
    function(0x10, 0x10b9, 0x5229); // IDE
    function(0x11, 0x10b9, 0x7101); // ALi M7101 power management
    function(0x12, 0x104c, 0xac56); // CardBus (placeholder identity)
    function(0x14, 0x10b9, 0x5237); // USB1 (OHCI)
    // Class, Interrupt Pin and Line as XP's DrossProbe read them (results/vaio-c1msx-unattended-20261212/probe-2-xp),
    // but as a cold start leaves USB2: no line (Dross's screen, 2026-12-12: "it says 255").
    for (device, class, line) in [(0x0c, 0x03_0000, 9), (0x0f, 0x0c_0310, 0xff), (0x10, 0x01_01a0, 0xff), (0x12, 0x06_0700, 9), (0x14, 0x0c_0310, 9)] {
        let config = pci.functions.get_mut(&(device, 0)).unwrap();
        config[8..12].copy_from_slice(&(class << 8 | 0x03u32).to_le_bytes());
        config[0x3c] = line;
        config[0x3d] = 1;
    }
    // 112 MB of RAM in 64 KB units. The links as XP leaves them (route value 1 is IRQ 9; LNK4, slot 0x0e's, has no
    // device and stays off), except LNK5, USB2's, which the cold start leaves off.
    pci.functions.get_mut(&(0x00, 0)).unwrap()[0x4a..0x4c].copy_from_slice(&0x0700u16.to_le_bytes());
    pci.functions.get_mut(&(0x07, 0)).unwrap()[0x48..0x4c].copy_from_slice(&[0x11, 0x01, 0x00, 0x11]);
    pci.functions.get_mut(&(0x07, 0)).unwrap()[0x74] = 0x01;
    pci.functions.get_mut(&(0x11, 0)).unwrap()[0x99] = 0x25; // EG00

    let mut io = vec![0u8; 65536].into_boxed_slice();
    io[PM1_CNT as usize] = 0; // legacy mode: SCI_EN clear
    Box::leak(Box::new(Vaio {
        memory: vec![
            Memory { base: RSDP, bytes: cells(rsdp) },
            Memory { base: FIRMWARE, bytes: cells(firmware) },
        ],
        io: Mutex::new(io),
        io_writes: Mutex::new(Vec::new()),
        ec: Mutex::new(ec),
        ec_accesses: AtomicU64::new(0),
        timeout_present_once: AtomicBool::new(false),
        queries: Mutex::new(VecDeque::new()),
        smis: Mutex::new(Vec::new()),
        pci: Mutex::new(pci),
        clock: AtomicU64::new(0),
        sci: Mutex::new(None),
        buttons: AtomicU32::new(0),
        notifies: Mutex::new(Vec::new()),
        logs: Mutex::new(Vec::new()),
    }))
}

impl Vaio {
    fn byte(&self, at: u64) -> *mut u8 {
        self.map(at, 1).cast()
    }
    /// The BIOS's side of the AML's mailbox (PHS0: command in BCMD, data in INF*, a write to SMIC, then BCMD goes 0).
    fn smi(&self) {
        let command = unsafe { self.byte(SMI0).read() };
        let (inf1, inf2) = unsafe { (self.byte(SMI0 + 5).read(), self.byte(SMI0 + 6).read()) };
        self.smis.lock().unwrap().push(command);
        let mut ec = self.ec.lock().unwrap();
        match command {
            // Read an EC register pair into INFD (PHSD/PHSB(0xc2, register)).
            0xc2 => {
                let value = ec[inf1 as usize] as u32 | (ec[inf1.wrapping_add(1) as usize] as u32) << 8;
                for (i, b) in value.to_le_bytes().iter().enumerate() {
                    unsafe { self.byte(SMI0 + 5 + i as u64).write(*b) };
                }
            }
            0xc3 => ec[inf1 as usize] = inf2,
            // Brightness: EC value to level and back (made up: eight levels).
            0xc6 => unsafe { self.byte(SMI0 + 5).write(inf1 / 32) },
            0xc7 => unsafe { self.byte(SMI0 + 5).write(inf1.min(7) * 32 + 16) },
            _ => {}
        }
        unsafe { self.byte(SMI0).write(0) };
    }
    fn ec_get(&self, at: u8) -> u8 {
        self.ec.lock().unwrap()[at as usize]
    }
    fn ec_set(&self, at: u8, value: u8) {
        self.ec.lock().unwrap()[at as usize] = value;
    }
    fn ec_word(&self, at: u8, value: u16) {
        let mut ec = self.ec.lock().unwrap();
        ec[at as usize..at as usize + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn port(&self, port: u16) -> u8 {
        self.io.lock().unwrap()[port as usize]
    }
    fn set_port(&self, port: u16, value: u8) {
        self.io.lock().unwrap()[port as usize] = value;
    }
    fn errors(&self) -> Vec<String> {
        self.logs.lock().unwrap().iter().filter(|(level, _)| *level <= 2).map(|(_, m)| m.clone()).collect()
    }
    fn take_notifies(&self) -> Vec<(u32, u64)> {
        std::mem::take(&mut *self.notifies.lock().unwrap())
    }
    fn take_pci_writes(&self) -> Vec<(u8, u8, usize, u8, u32)> {
        std::mem::take(&mut self.pci.lock().unwrap().writes)
    }
    fn raise_ec_events(&self, runtime: &mut Runtime, codes: &[u8]) {
        self.queries.lock().unwrap().extend(codes);
        self.set_port(GPE0_STS, self.port(GPE0_STS) | 2);
        let (_, handler, context) = self.sci.lock().unwrap().expect("SCI handler");
        assert_eq!(unsafe { handler(context as *mut c_void) }, 1, "the SCI is the EC's");
        while runtime.drain_work() != 0 {}
    }
}

unsafe impl Host for Vaio {
    fn flush_cpu_cache(&self) {}
    fn rsdp(&self) -> u64 {
        RSDP
    }
    fn map(&self, address: u64, length: usize) -> *mut c_void {
        for m in &self.memory {
            if address >= m.base && address + length as u64 <= m.base + m.bytes.len() as u64 {
                return UnsafeCell::raw_get(unsafe { m.bytes.as_ptr().add((address - m.base) as usize) }).cast();
            }
        }
        eprintln!("unmapped {address:#x}+{length:#x}");
        self.logs.lock().unwrap().push((1, format!("unmapped {address:#x}+{length:#x}")));
        std::ptr::null_mut()
    }
    unsafe fn unmap(&self, _address: *mut c_void, _length: usize) {}
    fn log(&self, level: u32, message: &str) {
        eprintln!("uACPI[{level}]: {}", message.trim_end());
        self.logs.lock().unwrap().push((level, message.trim_end().to_string()));
    }
    fn io_read(&self, port: u16, width: u8) -> Result<u32> {
        let io = self.io.lock().unwrap();
        let mut out = [0u8; 4];
        out[..width as usize].copy_from_slice(&io[port as usize..port as usize + width as usize]);
        Ok(u32::from_le_bytes(out))
    }
    fn io_write(&self, port: u16, width: u8, value: u32) -> Result<()> {
        self.io_writes.lock().unwrap().push((port, width, value));
        let bytes = value.to_le_bytes();
        {
            let mut io = self.io.lock().unwrap();
            for (i, byte) in bytes[..width as usize].iter().enumerate() {
                let at = port as usize + i;
                // Status registers clear the bits written as one.
                if (PM1_STS as usize..PM1_STS as usize + 2).contains(&at)
                    || (GPE0_STS as usize..GPE0_EN as usize).contains(&at)
                {
                    io[at] &= !byte;
                } else {
                    io[at] = *byte;
                }
            }
            if port == SMI_CMD && value == 0xf0 {
                io[PM1_CNT as usize] |= 1;
            }
            if port == SMI_CMD && value == 0xf1 {
                io[PM1_CNT as usize] &= !1;
            }
        }
        if port == SMIC {
            self.smi();
        }
        Ok(())
    }
    fn pci_read(&self, address: PciAddress, offset: usize, width: u8) -> Result<u32> {
        assert_eq!((address.segment, address.bus), (0, 0));
        let pci = self.pci.lock().unwrap();
        let Some(config) = pci.functions.get(&(address.device, address.function)) else {
            return Ok(u32::MAX >> (32 - 8 * width as u32));
        };
        let mut out = [0u8; 4];
        out[..width as usize].copy_from_slice(&config[offset..offset + width as usize]);
        Ok(u32::from_le_bytes(out))
    }
    fn pci_write(&self, address: PciAddress, offset: usize, width: u8, value: u32) -> Result<()> {
        let mut pci = self.pci.lock().unwrap();
        pci.writes.push((address.device, address.function, offset, width, value));
        let config = pci.functions.get_mut(&(address.device, address.function)).ok_or(NOT_FOUND)?;
        config[offset..offset + width as usize].copy_from_slice(&value.to_le_bytes()[..width as usize]);
        Ok(())
    }
    fn ec_read(&self, address: u8) -> Result<u8> {
        self.ec_accesses.fetch_add(1, Ordering::Relaxed);
        if address == EC_BATTERY_PRESENT && self.timeout_present_once.swap(false, Ordering::Relaxed) {
            return Err(acpi_runtime::TIMEOUT);
        }
        Ok(self.ec_get(address))
    }
    fn ec_write(&self, address: u8, value: u8) -> Result<()> {
        self.ec_accesses.fetch_add(1, Ordering::Relaxed);
        self.ec_set(address, value);
        Ok(())
    }
    fn ec_query(&self) -> Result<Option<u8>> {
        Ok(self.queries.lock().unwrap().pop_front())
    }
    fn now_ns(&self) -> u64 {
        self.clock.fetch_add(1000, Ordering::Relaxed)
    }
    fn stall_us(&self, us: u8) {
        self.clock.fetch_add(us as u64 * 1000, Ordering::Relaxed);
    }
    fn sleep_ms(&self, ms: u64) {
        self.clock.fetch_add(ms * 1_000_000, Ordering::Relaxed);
    }
    fn relax(&self) {
        self.clock.fetch_add(1_000_000, Ordering::Relaxed);
    }
    fn thread_id(&self) -> usize {
        1
    }
    fn irq_save(&self) -> usize {
        0
    }
    fn irq_restore(&self, _state: usize) {}
    fn install_irq(&self, irq: u32, handler: InterruptHandler, context: *mut c_void) -> Result<*mut c_void> {
        *self.sci.lock().unwrap() = Some((irq, handler, context as usize));
        Ok(1usize as *mut c_void)
    }
    unsafe fn uninstall_irq(&self, _handler: InterruptHandler, _handle: *mut c_void) -> Result<()> {
        *self.sci.lock().unwrap() = None;
        Ok(())
    }
    fn wait_for_irqs(&self) -> Result<()> {
        Ok(())
    }
    fn power_button(&self) {
        self.buttons.fetch_add(1, Ordering::AcqRel);
    }
    fn notify(&self, token: u32, value: u64) {
        self.notifies.lock().unwrap().push((token, value));
    }
}

fn integers(value: &Value) -> Vec<u64> {
    value.package().unwrap().iter().filter_map(|v| v.integer().ok()).collect()
}
fn path(text: &str) -> CString {
    CString::new(text).unwrap()
}
fn eval(runtime: &mut Runtime, at: &str) -> Value {
    runtime.evaluate(&path(at), &[]).unwrap_or_else(|e| panic!("{at}: status {e}"))
}
fn found(runtime: &mut Runtime, id: &str) -> Vec<String> {
    runtime
        .find_devices(&path(id))
        .unwrap()
        .into_iter()
        .map(|p| p.into_string().unwrap())
        .collect()
}

const BAT1: u32 = 1;
const ACAD: u32 = 2;
const LID: u32 = 3;
const ATF0: u32 = 4;
const PWRB: u32 = 5;

#[test]
fn the_vaio_dsdt_loads_initializes_and_answers_through_the_interpreter() {
    let vaio = machine();

    // Tables and namespace, in legacy mode as the BIOS leaves the machine.
    let mut runtime = Runtime::new(vaio, false).expect("tables");
    runtime.load_namespace().expect("the real DSDT loads");
    assert_eq!(vaio.errors(), Vec::<String>::new(), "no error while loading");
    let (irq, _, _) = vaio.sci.lock().unwrap().expect("SCI handler installed by namespace load");
    assert_eq!(irq, 9, "the FADT's SCI");
    assert_eq!(vaio.port(PM1_CNT) & 1, 0, "still legacy: nothing asked for ACPI mode yet");
    assert_eq!(runtime.sleep_types(3), Ok((3, 3)));
    assert_eq!(runtime.sleep_types(4), Ok((4, 4)));
    assert_eq!(runtime.sleep_types(5), Ok((5, 5)));
    eprintln!("step: namespace loaded; SCI {irq}; S3/S4/S5 types (3,3) (4,4) (5,5)");

    // PCI interrupt links, as acpid sets them on the VAIO: right after the load, before USB is taken from the BIOS, so
    // in legacy mode, before _REG and _INI and with the EC nobody's. Only the ISA bridge's routing registers and the
    // functions' Interrupt Line registers are touched.
    vaio.take_pci_writes();
    let ec_before = vaio.ec_accesses.load(Ordering::Relaxed);
    let lnk5 = c"\\_SB_.PCI0.ISA_.LNK5";
    let mut routing = links::Routing::read(&mut runtime).expect("the root bridge's _PRT");
    assert_eq!(routing.bridge.to_str(), Ok("\\_SB_.PCI0"));
    assert_eq!(routing.sci, Some(9));
    assert_eq!(routing.routes.len(), 15);
    let route = |device: u8, pin: u8| routing.routes.iter().find(|r| (r.device, r.pin) == (device, pin)).and_then(|r| r.link.clone());
    assert_eq!(route(0x0f, 0).as_deref(), Some(lnk5), "USB2's pin A");
    assert_eq!(route(0x14, 0).as_deref(), Some(c"\\_SB_.PCI0.ISA_.LNKU"), "USB1's pin A");
    assert_eq!(route(0x10, 0), None, "IDE has no entry");
    let functions: Vec<_> = routing.functions.iter().map(|f| (f.bdf(), f.pin, f.line)).collect();
    assert_eq!(functions, [(0x60, 1, 9), (0x78, 1, 0xff), (0x80, 1, 0xff), (0x90, 1, 9), (0xa0, 1, 9)]);
    let usb2 = routing.functions[1];
    assert_eq!(links::current(&mut runtime, lnk5), Ok(None));
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.LNK5._STA"), Value::Integer(0x09), "present, not enabled");
    assert_eq!(links::possible(&mut runtime, lnk5), Ok(1 << 9), "_PRS: IRQ (Level, ActiveLow, Shared) {{9}}");
    assert_eq!(links::current(&mut runtime, c"\\_SB_.PCI0.ISA_.LNKU"), Ok(Some(9)));
    vaio.take_pci_writes();
    let outcomes = routing.route_unrouted(&mut runtime);
    assert_eq!(outcomes, [links::Outcome::Routed { function: usb2, link: lnk5.into(), line: 9 }], "IDE in compatibility mode is left");
    let writes = vaio.take_pci_writes();
    eprintln!("step: before ACPI mode, USB2 (00:0f.0) pin A is LNK5's, off; route_unrouted set it to IRQ 9 by _SRS; PCI writes {writes:x?}");
    // PIR5 is the low half of the bridge's register 0x4a (ByteAcc, Preserve): the write keeps PIR6, and goes nowhere
    // near 0x79. Then USB2's Interrupt Line.
    assert_eq!(writes, [(0x07, 0, 0x4a, 1, 0x01), (0x0f, 0, 0x3c, 1, 9)]);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.LNK5._STA"), Value::Integer(0x0b));
    assert_eq!(routing.functions[1].line, 9);
    assert_eq!(vaio.ec_accesses.load(Ordering::Relaxed), ec_before, "no EC transaction");
    assert!(vaio.smis.lock().unwrap().is_empty(), "no SMI");
    assert_eq!(vaio.port(PM1_CNT) & 1, 0, "still legacy");
    // The next run (a restart of acpid) finds nothing to route and writes nothing.
    let mut again = links::Routing::read(&mut runtime).unwrap();
    assert_eq!(again.route_unrouted(&mut runtime), []);
    assert_eq!(vaio.take_pci_writes(), []);
    // %link=PATH:off and back, as QEMU's tests make the cold start: _DIS, then 0xff in USB2's register; _SRS, then 9.
    let (now, changed) = again.set(&mut runtime, c"\\_SB.PCI0.ISA.LNK5", None).unwrap();
    assert_eq!((now, changed.iter().map(|f| (f.bdf(), f.line)).collect::<Vec<_>>()), (None, vec![(0x78, 0xff)]));
    assert_eq!(vaio.take_pci_writes(), [(0x07, 0, 0x4a, 1, 0x00), (0x0f, 0, 0x3c, 1, 0xff)]);
    let (now, changed) = again.set(&mut runtime, c"\\_SB.PCI0.ISA.LNK5", Some(9)).unwrap();
    assert_eq!((now, changed.iter().map(|f| (f.bdf(), f.line)).collect::<Vec<_>>()), (Some(9), vec![(0x78, 9)]));
    assert_eq!(vaio.take_pci_writes(), [(0x07, 0, 0x4a, 1, 0x01), (0x0f, 0, 0x3c, 1, 9)]);
    assert_eq!(vaio.errors(), Vec::<String>::new());
    eprintln!("step: a second pass routes nothing; LNK5 off by _DIS writes 0x4a=0 and 0xff to 00:0f.0, back on by _SRS");

    // ACPI mode through the FADT's SMI command, after the SCI has its handler.
    assert_eq!(runtime.enter_acpi_mode(), Ok(true));
    assert!(vaio.io_writes.lock().unwrap().contains(&(SMI_CMD, 1, 0xf0)));
    assert_eq!(vaio.port(PM1_CNT) & 1, 1);
    assert_eq!(runtime.enter_acpi_mode(), Ok(false), "a second run finds it on");
    eprintln!("step: ACPI mode entered by writing 0xf0 to port 0xb1");

    // Before the EC has an owner (ECOK 0), the AML goes through the BIOS's SMI mailbox instead.
    let ec_before = vaio.ec_accesses.load(Ordering::Relaxed);
    assert_eq!(eval(&mut runtime, "\\_SB.LID._LID"), Value::Integer(4), "open, through SMI 0xc2");
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._STA"), Value::Integer(0x1f));
    assert_eq!(vaio.smis.lock().unwrap().as_slice(), &[0xc2, 0xc2]);
    assert_eq!(vaio.ec_accesses.load(Ordering::Relaxed), ec_before, "no EC transaction before its owner");
    vaio.smis.lock().unwrap().clear();
    eprintln!("step: before the EC is owned, _LID and _STA answer through the SMI mailbox only");

    // The EC: by _HID, with its ports and GPE from the namespace.
    let ecs = found(&mut runtime, "PNP0C09");
    assert_eq!(ecs, ["\\_SB_.PCI0.ISA_.EC0_"]);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0._GPE"), Value::Integer(1));
    let crs = eval(&mut runtime, "\\_SB.PCI0.ISA.EC0._CRS");
    assert_eq!(
        resources::parse(crs.bytes().unwrap()),
        Some(vec![
            Resource::Io { minimum: 0x62, maximum: 0x62, alignment: 1, length: 1 },
            Resource::Io { minimum: 0x66, maximum: 0x66, alignment: 1, length: 1 },
        ])
    );
    runtime.install_ec(&path(&ecs[0]), 1).expect("EC handler");
    assert_eq!(vaio.port(GPE0_EN) & 2, 2, "the EC's GPE 1 enabled");
    eprintln!("step: EC0 found by PNP0C09 at ports 0x62/0x66, GPE 1; handler installed and GPE enabled");

    // _REG, _STA and _INI across the namespace.
    runtime.initialize_namespace().expect("the real DSDT initializes");
    assert_eq!(vaio.errors(), Vec::<String>::new(), "no error while initializing");
    assert_eq!(runtime.integer(c"\\_SB.PCI0.ISA.EC0.ECOK"), Ok(1), "_REG connected the EC");
    assert_eq!(runtime.integer(c"\\_SB.OSTP"), Ok(4), "\\_SB._INI saw _OSI(\"Windows 2001\")");
    assert_eq!(eval(&mut runtime, "\\CKOS"), Value::Integer(0), "_OS reads as Windows NT");
    let writes = vaio.take_pci_writes();
    eprintln!("step: namespace initialized; ECOK 1, OSTP 4, CKOS 0; PCI writes by _INI: {writes:x?}");
    // CDE1 (0xe1) is in a DWordAcc field: a read-modify-write of the dword at 0xe0.
    assert!(writes.iter().any(|w| (w.0, w.2, w.3) == (0x12, 0xe0, 4) && w.4 & 0xff00 == 0), "CRD0._INI clears CDE1");
    assert!(writes.iter().any(|w| (w.0, w.2) == (0x00, 0xa8)), "LRA0._INI turns the fan's control off");
    assert!(vaio.smis.lock().unwrap().is_empty(), "initialization went through the EC, not SMI");

    runtime.install_power_button().expect("PNP0C0C");
    for (at, token) in [
        ("\\_SB.PCI0.ISA.EC0.BAT1", BAT1),
        ("\\_SB.PCI0.ISA.EC0.ACAD", ACAD),
        ("\\_SB.LID", LID),
        ("\\_TZ.ATF0", ATF0),
        ("\\_SB.PWRB", PWRB),
    ] {
        runtime.watch(&path(at), token).unwrap_or_else(|e| panic!("watch {at}: {e}"));
    }

    // Every device acpid looks for, and the stick it leaves to i8042d.
    for (id, paths) in [
        ("PNP0C0A", &["\\_SB_.PCI0.ISA_.EC0_.BAT1"][..]),
        ("ACPI0003", &["\\_SB_.PCI0.ISA_.EC0_.ACAD"]),
        ("PNP0C0D", &["\\_SB_.LID_"]),
        ("PNP0C0C", &["\\_SB_.PWRB"]),
        ("SNY6001", &["\\_SB_.PCI0.ISA_.SPIC"]),
        ("SNY5001", &["\\_SB_.PCI0.ISA_.SNC_"]),
        ("PNP0C0B", &["\\_TZ_.LRA0"]),
        ("PNP0303", &["\\_SB_.PCI0.ISA_.KBC0"]),
        ("PNP0F13", &["\\_SB_.PCI0.ISA_.MSE0"]),
        ("SNY9004", &["\\_SB_.PCI0.ISA_.MSE0"]),
        ("PNP0C0F", &[]),
    ] {
        let got = found(&mut runtime, id);
        if id == "PNP0C0F" {
            assert_eq!(got.len(), 9, "nine PCI links: {got:?}");
        } else {
            assert_eq!(got, paths, "{id}");
        }
    }
    assert_eq!(found(&mut runtime, "PNP0C0E"), Vec::<String>::new(), "no sleep button device");
    eprintln!("step: battery, AC, lid, power button, SPIC, SNC, fan, keyboard, stick and nine links found by id");

    // Battery and AC through the EC.
    let ec_before = vaio.ec_accesses.load(Ordering::Relaxed);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._STA"), Value::Integer(0x1f));
    let bif = eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._BIF");
    let items = bif.package().unwrap();
    assert_eq!(items.len(), 13);
    assert_eq!(integers(&bif), [0, 20000, 19000, 0, 11100, 0, 0x78, 0, 0x0a]);
    assert_eq!(items[11], Value::String(b"LION".to_vec()));
    assert_eq!(items[12], Value::String(b"Sony Corp.".to_vec()));
    let bst = eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._BST");
    assert_eq!(integers(&bst), [2, 800 * 12000 / 1000, 15000, 12000]);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.ACAD._PSR"), Value::Integer(1));
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.ACAD._STA"), Value::Integer(0x0f));
    // Discharging: the EC's current is signed, _BST's rate is its magnitude in mW.
    vaio.ec_set(EC_BATTERY_PRESENT, 0b001);
    vaio.ec_set(EC_B1ST, 1);
    vaio.ec_word(EC_B1RT, (-900i16) as u16);
    vaio.ec_word(EC_B1VO, 11500);
    assert_eq!(integers(&eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._BST")), [1, 900 * 11500 / 1000, 15000, 11500]);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.ACAD._PSR"), Value::Integer(0));
    vaio.ec_word(EC_B1RT, 0xffff);
    assert_eq!(integers(&eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._BST"))[1], 0xffff_ffff, "unknown rate");
    vaio.ec_set(EC_BATTERY_PRESENT, 0b100);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._STA"), Value::Integer(0x0f), "battery out");
    assert!(vaio.ec_accesses.load(Ordering::Relaxed) > ec_before);
    assert!(vaio.smis.lock().unwrap().is_empty(), "battery and AC never go through SMI once the EC is owned");
    eprintln!("step: BAT1 _STA 0x1f/_BIF {:?}/_BST {:?}; ACAD _PSR 1/0; rate sign and 0xffff handled", integers(&bif), integers(&bst));

    // Lid through the EC.
    assert_eq!(eval(&mut runtime, "\\_SB.LID._LID"), Value::Integer(1));
    vaio.ec_set(EC_LID, 0);
    assert_eq!(eval(&mut runtime, "\\_SB.LID._LID"), Value::Integer(0));
    vaio.ec_set(EC_LID, 0b100);
    eprintln!("step: LID _LID 1 open, 0 closed (EC 0x82 bit 2)");

    // Thermal zone: temperatures in tenths of a kelvin; _TMP also drives the fan through the north bridge.
    assert_eq!(eval(&mut runtime, "\\_TZ.ATF0._AC0"), Value::Integer(70 * 10 + 2731));
    assert_eq!(eval(&mut runtime, "\\_TZ.ATF0._CRT"), Value::Integer(95 * 10 + 2731));
    vaio.take_pci_writes();
    assert_eq!(eval(&mut runtime, "\\_TZ.ATF0._TMP"), Value::Integer(55 * 10 + 2731));
    assert!(vaio.take_pci_writes().is_empty(), "below the trip point _TMP leaves the fan");
    vaio.ec_word(EC_A1TP, 72 << 8);
    vaio.ec_set(0x95, 3); // ATFA: fan speed the EC asks for
    assert_eq!(eval(&mut runtime, "\\_TZ.ATF0._TMP"), Value::Integer(72 * 10 + 2731));
    let fan = vaio.take_pci_writes();
    assert!(fan.iter().all(|w| (w.0, w.2) == (0, 0xa8)) && !fan.is_empty(), "{fan:x?}");
    vaio.ec_word(EC_A1TP, 55 << 8);
    eprintln!("step: ATF0 _AC0 3431 _CRT 3681 _TMP 3281; at 72 C _TMP writes the fan control (00:00.0 0xa8): {fan:x?}");

    // The SPIC: _CRS from the EC's SLOB/SHIB/SIRQ, _SRS and _DIS back into them.
    let spic = |runtime: &mut Runtime| resources::parse(eval(runtime, "\\_SB.PCI0.ISA.SPIC._CRS").bytes().unwrap()).unwrap();
    assert_eq!(
        spic(&mut runtime),
        [Resource::Io { minimum: 0x1080, maximum: 0x1080, alignment: 1, length: 0x20 }, Resource::Irq { mask: 1 << 11, flags: None }]
    );
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.SPIC._STA"), Value::Integer(0x0f));
    let prs = resources::parse(eval(&mut runtime, "\\_SB.PCI0.ISA.SPIC._PRS").bytes().unwrap()).unwrap();
    let ios: Vec<u16> = prs.iter().filter_map(|r| if let Resource::Io { minimum, .. } = r { Some(*minimum) } else { None }).collect();
    assert_eq!(ios, [0x1080, 0x10a0, 0x10c0, 0x10e0]);
    assert!(prs.contains(&Resource::Irq { mask: (1 << 6) | (1 << 9) | (1 << 10) | (1 << 11), flags: None }));
    runtime.evaluate(c"\\_SB.PCI0.ISA.SPIC._DIS", &[]).unwrap();
    assert_eq!((vaio.ec_get(EC_SIRQ), vaio.ec_get(EC_SHIB), vaio.ec_get(EC_SLOB)), (0, 0, 0));
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.SPIC._STA"), Value::Integer(0x0d), "disabled");
    let after_dis = spic(&mut runtime);
    let template = resources::io_and_irq(0x10a0, 0x20, 10);
    runtime.evaluate(c"\\_SB.PCI0.ISA.SPIC._SRS", &[Arg::Buffer(&template)]).unwrap();
    assert_eq!((vaio.ec_get(EC_SIRQ), vaio.ec_get(EC_SHIB), vaio.ec_get(EC_SLOB)), (0x40, 0x10, 0xa0));
    let template = resources::io_and_irq(0x1080, 0x20, 11);
    runtime.evaluate(c"\\_SB.PCI0.ISA.SPIC._SRS", &[Arg::Buffer(&template)]).unwrap();
    assert_eq!((vaio.ec_get(EC_SIRQ), vaio.ec_get(EC_SHIB), vaio.ec_get(EC_SLOB)), (0x80, 0x10, 0x80));
    assert_eq!(spic(&mut runtime)[1], Resource::Irq { mask: 1 << 11, flags: None });
    eprintln!("step: SPIC _CRS 0x1080/0x20 IRQ 11, _PRS 0x1080..0x10e0 IRQ 6/9/10/11; _DIS zeroes EC 0x9b-0x9d and _CRS then reads {after_dis:x?}; _SRS writes SIRQ 0x80 SHIB 0x10 SLOB 0x80 for 0x1080/IRQ 11");
    assert!(vaio.smis.lock().unwrap().is_empty());

    // The SNC's brightness methods always go through SMI (the mailbox must be mapped for them); its EC field is BRIT.
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.SNC.GBRT"), Value::Integer(0x60 / 32));
    runtime.evaluate(c"\\_SB.PCI0.ISA.SNC.SBRT", &[Arg::Integer(5)]).unwrap();
    assert_eq!(vaio.ec_get(EC_BRIT), 5 * 32 + 16);
    assert_eq!(vaio.smis.lock().unwrap().as_slice(), &[0xc6, 0xc7]);
    vaio.smis.lock().unwrap().clear();
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.SNC.GPID"), Value::Integer(0x25));
    eprintln!("step: SNC GBRT/SBRT run through SMI 0xc6/0xc7 and write EC BRIT (0x96); GPID reads the PMU");

    // The links: all on IRQ 9, level, active low, shared.
    let link = resources::parse(eval(&mut runtime, "\\_SB.PCI0.ISA.LNK1._CRS").bytes().unwrap()).unwrap();
    assert_eq!(link, [Resource::Irq { mask: 1 << 9, flags: Some(0x18) }]);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.LNK1._STA"), Value::Integer(0x0b));
    assert_eq!(links::current(&mut runtime, c"\\_SB_.PCI0.ISA_.LNK5"), Ok(Some(9)), "_REG and _INI left LNK5 as routed");
    eprintln!("step: LNK1 _CRS IRQ 9 level/low/shared, _STA 0x0b; LNK5 still on 9 after _INI");

    // EC events: the SCI, GPE 1, the query, the _Qxx method and its Notify.
    assert_eq!(vaio.take_notifies(), []);
    vaio.raise_ec_events(&mut runtime, &[0x60]);
    assert_eq!(vaio.buttons.load(Ordering::Acquire), 1, "_Q60: the power button");
    assert_eq!(vaio.take_notifies(), [(PWRB, 0x80)]);
    vaio.raise_ec_events(&mut runtime, &[0x66]);
    assert_eq!(vaio.take_notifies(), [(LID, 0x80)]);
    vaio.raise_ec_events(&mut runtime, &[0x50, 0x51]);
    assert_eq!(vaio.take_notifies(), [(ACAD, 0x80), (BAT1, 0x01), (BAT1, 0x80)], "battery out: Device Check");
    vaio.ec_set(EC_BATTERY_PRESENT, 0b101);
    vaio.raise_ec_events(&mut runtime, &[0x51, 0x58, 0x5f, 0x53, 0x5e, 0x42]);
    assert_eq!(vaio.take_notifies(), [(BAT1, 0x00), (BAT1, 0x80), (ATF0, 0x81), (ATF0, 0x80)]);
    assert_eq!(vaio.buttons.load(Ordering::Acquire), 1);
    assert_eq!(vaio.port(GPE0_STS) & 2, 0, "GPE 1 acknowledged");
    assert_eq!(vaio.port(GPE0_EN) & 2, 2, "and enabled again");
    assert_eq!(vaio.errors(), Vec::<String>::new());
    eprintln!("step: EC queries 0x60 power button, 0x66 lid, 0x50 AC, 0x51 battery, 0x58/0x5f thermal reach their Notify; 0x53/0x5e/0x42 are quiet");

    // acpid's first find_devices(PNP0C0A) runs BAT1._STA. If its EC read times out, uACPI
    // silently omits BAT1 even though it remains in the namespace. A later discovery is necessary.
    vaio.timeout_present_once.store(true, Ordering::Relaxed);
    assert!(found(&mut runtime, "PNP0C0A").is_empty());
    let errors = vaio.errors();
    assert!(errors.iter().any(|line| line.contains("wait timed out")) && errors.iter().any(|line| line.contains("BAT1._STA")), "{errors:?}");
    eprintln!("expected injected BAT1._STA failure: {errors:?}");
    vaio.logs.lock().unwrap().clear();
    assert_eq!(found(&mut runtime, "PNP0C0A"), ["\\_SB_.PCI0.ISA_.EC0_.BAT1"]);
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.BAT1._STA"), Value::Integer(0x1f));
    assert_eq!(eval(&mut runtime, "\\_SB.PCI0.ISA.EC0.ACAD._PSR"), Value::Integer(1));

    // _PTS for S5 does nothing; the reset register is the keyboard controller's.
    vaio.take_pci_writes();
    runtime.evaluate(c"\\_PTS", &[Arg::Integer(5)]).unwrap();
    assert!(vaio.take_pci_writes().is_empty());

    // PC preparation/rehearsal, using the actual Sony AML but emulated
    // EC/SMI, GPE/PM1 and RAM. Never write SLP_EN. The BIOS wake vector and
    // S0 event masks are the firmware owner's responsibility on both paths.
    let facs = || unsafe { std::slice::from_raw_parts(vaio.byte(FACS), 64).to_vec() };
    let saved_facs = facs();
    let before = vaio.io_read(PM1_STS + 2, 2).unwrap();
    vaio.smis.lock().unwrap().clear();
    vaio.pci.lock().unwrap().functions.get_mut(&(0x11,0)).unwrap()[0x8a] = 0x53;
    runtime.prepare_s3(0x70000).unwrap();
    assert_eq!(&facs()[12..16], &0x70000u32.to_le_bytes());
    assert_eq!(vaio.take_pci_writes().as_slice(), &[(0x11, 0, 0x8a, 1, 0x50)]);
    let sleep = runtime.arm_s3().unwrap();
    assert_eq!(sleep.a, 1 | (3 << 10) | (1 << 13));
    assert_eq!(sleep.b, 0);
    assert_eq!(vaio.io_read(PM1_CNT, 2).unwrap() as u64, sleep.a & !(1 << 13));
    runtime.enable_rtc_wake().unwrap();
    assert_ne!(vaio.io_read(PM1_STS+2, 2).unwrap() & (1 << 10), 0);
    runtime.finish_s3().unwrap();
    runtime.drain_work();
    assert_eq!(facs(), saved_facs);
    assert_eq!(vaio.io_read(PM1_STS+2,2).unwrap(), before);
    assert_eq!(vaio.port(GPE0_EN) & 2, 2);
    assert_eq!(*vaio.smis.lock().unwrap(), [0xc4], "_WAK wake reason through SMI0");
    assert_eq!(vaio.buttons.load(Ordering::Acquire), 1, "Device Wake is not a press");

    // Stop: every GPE and fixed event off, nothing latched.
    vaio.set_port(GPE0_STS, 0x02);
    runtime.quiesce().unwrap();
    assert_eq!((vaio.port(GPE0_EN), vaio.port(GPE0_STS)), (0, 0));
    assert_eq!(vaio.port(PM1_STS + 3) & 1, 0, "no power button enable");
    drop(runtime);
    assert_eq!((vaio.port(PM1_STS + 2), vaio.port(PM1_STS + 3)), (0, 0), "the global lock's enable goes with the interpreter");
    assert_eq!(vaio.port(PM1_CNT) & 1, 1, "a stopped service leaves ACPI mode on");
    assert!(vaio.sci.lock().unwrap().is_none(), "the SCI handler is released");
    let errors = vaio.errors();
    assert_eq!(errors, Vec::<String>::new());
    eprintln!("step: quiesce left GPE and PM1 enables 0 and nothing latched; drop kept ACPI mode and released the SCI");
}
