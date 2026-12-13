//! acpid on a PC whose kernel has wired interrupt lines and no ECAM (`kernel/src/platform/pc`, the 32-bit kernel):
//! QEMU's `pc` machine (`%machine=pc`) and the Sony VAIO PCG-C1MSX (`%machine=sony-c1msx`).
//!
//! A start loads the namespace, which binds the SCI's line from the `sci` grant (level-triggered, shared: on the VAIO
//! every PCI function is on it too), and only then asks the firmware for ACPI mode, so that every SCI from then on
//! has an owner that answers it. Then it takes the embedded controller (PNP0C09, at the ports and GPE its `_CRS` and
//! `_GPE` name), runs `_REG`/`_STA`/`_INI`, and serves:
//!
//! - the power button, fixed or a control method's Notify: `DPW1` records on `events` (powerd's);
//! - the lid (PNP0C0D): `_LID` after each Notify, as powerd's `E 3` record on `events`;
//! - the battery (PNP0C0A) and the AC adapter (ACPI0003): powerd's battery snapshot on `battery`, which powerd takes
//!   as its `smc` channel (`SPQ1` asks, `SPA1` answers; `battery.rs`);
//! - on the VAIO, the panel's backlight (EC register 0x96, under the firmware's global lock) on `brightness`
//!   (`DBQ1`/`DBS1`), and Sony's SPIC (SNY6001; `spic.rs`): its Fn keys and jog dial to the seat (`seat`), and
//!   Bluetooth's power, off unless `%bluetooth=on`, switched on `bluetooth` (`BTQ1`/`BTS1`), and the camera module's
//!   power and registers for its driver on `camera` (`CMQ1`, `spic::camera`'s commands only).
//!
//! On the VAIO the BIOS's USB keyboard emulation and the EC collide until USB is taken from the BIOS (vaio/HARDWARE.md,
//! quirk 2): nothing here touches the EC, nor asks for ACPI mode, before a message arrives on `bios-usb`. QEMU's `pc`
//! waits the same way when it is given `bios-usb` (vaio/line9-qemu.conf: the VAIO's start, with the SCI and both USB
//! controllers on line 9).
//!
//! A stop turns every GPE and fixed event off and clears them, takes the SPIC's window down (its `_DIS`), lets the
//! line go and leaves ACPI mode on; the next run asks for nothing the firmware has not already done, and runs
//! `_REG` and `_INI` again (on QEMU's tables and the VAIO's that changes nothing a run depends on: the VAIO's `_INI`s
//! write the same PCI registers again and set ECOK, OSTP and CKOS to what they were). DRIVER-RESTART.md counts
//! `_INI`/`_REG` among the firmware one-shots that restart only by handover; on these two machines they are not.
//!
//! Right after the load, before it waits for anything, acpid routes PCI interrupts (`acpi_runtime::links`): every
//! function whose Interrupt Line register names no line gets the line its pin's link (PNP0C0F, by the root bridge's
//! `_PRT`) is on, the link put first through its `_SRS` on a line its `_PRS` offers if the BIOS left it off; the
//! register then says it, and pcid reads it there when the function's driver asks for its interrupt. After a cold
//! start the VAIO's BIOS leaves 00:0f.0, its second USB controller, without one (LNK5 off, the register 255). The
//! links' methods touch only the ISA bridge's routing registers (0x48-0x4b, 0x74) through pcid, never the EC, so this
//! runs before USB is taken from the BIOS (the host test on the VAIO's tables checks it), and init starts the USB
//! drivers once acpid says so: one message (`routed`) on `pci-routed`, whatever it found. A later run finds the
//! registers set and changes nothing.
//!
//! `%link=PATH:LINE[,...]` sets PCI interrupt links through their `_SRS` first, and `PATH:off` takes one's line away
//! (its `_DIS`); either way the Interrupt Line register of each function behind it then says what its `_CRS` does
//! (255 for none). QEMU's tests put a PCI device on the SCI's line with it, as the VAIO's BIOS has every function, and
//! make the VAIO's cold start with `off`, which the routing then undoes.
//!
//! The VAIO's line gives the AML exactly the ports its FADT and DSDT name (the PM1 event block, timer, GPE0 and PM2
//! at 0x8000-0x803f; the SMI port at 0x8084 beside PM1 control at 0x8086; the SMI command 0xb1; the EC; CardBus's
//! ExCA index at 0x3e0) and the SPIC's window and line:
//!
//! ```text
//! ioport acpi-smi 0xb1 1
//! ioport acpi-pm 0x8000 0x40
//! ioport acpi-pm1 0x8084 4
//! ioport acpi-ec-data 0x62 1
//! ioport acpi-ec-command 0x66 1
//! ioport acpi-exca 0x3e0 2
//! ioport acpi-spic 0x1080 0x20
//! gsi acpi-sci 9 1
//! gsi acpi-spic-irq 11 1
//! service acpid @acpi=firmware @acpi-smi=ports/0xb1/1 @acpi-pm=ports/0x8000/0x40 @acpi-pm1=ports/0x8084/4
//!     @acpi-ec-data=ports/0x62/1 @acpi-ec-command=ports/0x66/1 @acpi-exca=ports/0x3e0/2 @acpi-spic=ports/0x1080/0x20
//!     @acpi-sci=sci @acpi-spic-irq=spic-irq @acpi-events=events @acpi-battery=battery @acpi-brightness=brightness
//!     @acpi-bluetooth=bluetooth @acpi-camera=camera @seat=seat @bios-usb=bios-usb @acpi-routed=pci-routed %machine=sony-c1msx
//!     %pci=firmware
//! ```
//!
//! (one line in init.conf), with powerd given the other ends as `@acpi-events=events @acpi-battery=smc`, settingsd
//! `display-brightness` the brightness channel's, and the USB driver that takes both controllers from the BIOS the
//! other end of `bios-usb`, on which it writes one message (any) once it has. The AML's own mailbox to the BIOS's SMI
//! handler (`SMI0`, memory at 0x06efcb38, the FACS's page) is not among the tables the kernel hands over; nothing
//! acpid does needs it once the EC is owned (the host test on the VAIO's tables, `acpi-runtime/tests/vaio_c1msx.rs`,
//! checks that no SMI is made), but `physical acpi-smi0 0x06efc000 0x1000` with `@acpi-smi0=region/0x06efc000/0x1000`
//! gives it, if the kernel grants that page. QEMU's lines are in `test-qemu.py`.
mod sleep;
use crate::platform::{Platform, SCI_BIT};
use acpi_runtime::links::{self, Outcome, Routing};
use acpi_runtime::{Arg, Host, INVALID_ARGUMENT, Result, Runtime, Value, resources};
use acpid::{battery, spic, wire};
use alloc::{boxed::Box, ffi::CString, format, string::String, vec::Vec};
use core::ffi::CStr;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, pci::Pci, println, seat::Seat, service::Service, sys};
use powerd::platform::Event;

const STOP: u64 = 1 << 0;
const _: () = assert!(SCI_BIT == 1 << 1);
const BATTERY: u64 = 1 << 2;
const BRIGHTNESS: u64 = 1 << 3;
const BLUETOOTH: u64 = 1 << 4;
const SPIC: u64 = 1 << 5;
const BIOS_USB: u64 = 1 << 6;
const CAMERA: u64 = 1 << 7;
/// How long a start may take, once it no longer waits for USB.
const STARTUP_MS: u64 = 30_000;
/// How often the loop looks for an ACPI event without an interrupt: a line another owner keeps as an edge, or QEMU's
/// line 9, which is the last of its sources to change rather than their OR, can lose one.
const LOOK_MS: u64 = 1000;
/// How long the firmware's global lock is waited for.
const LOCK_MS: u16 = 500;
const SPIC_BASE: u16 = 0x1080;
const SPIC_LINE: u8 = 11;
// Watched devices' tokens.
const LID: u32 = 1;
const BATTERY_DEVICE: u32 = 2;
const ADAPTER: u32 = 3;
const THERMAL: u32 = 4;

fn path(device: &CStr, name: &str) -> CString {
    CString::new(format!("{}.{name}", device.to_str().unwrap_or("?"))).expect("ACPI path")
}
fn integer(runtime: &mut Runtime, device: &CStr, name: &str) -> Result<u64> {
    runtime.evaluate(&path(device, name), &[])?.integer()
}
fn integers<const N: usize>(value: &Value) -> Option<[u64; N]> {
    let mut out = [0; N];
    for (dst, field) in out.iter_mut().zip(value.package().ok()?.get(..N)?) {
        *dst = field.integer().ok()?;
    }
    Some(out)
}
fn first(runtime: &mut Runtime, id: &CStr) -> Option<CString> {
    runtime.find_devices(id).ok().and_then(|found| found.into_iter().next())
}
fn resources_of(runtime: &mut Runtime, device: &CStr, name: &str) -> Option<Vec<resources::Resource>> {
    resources::parse(runtime.evaluate(&path(device, name), &[]).ok()?.bytes().ok()?)
}
fn show(p: &CStr) -> &str {
    p.to_str().unwrap_or("?")
}

/// The battery and the adapter, as powerd's snapshot.
struct Power {
    battery: Option<CString>,
    adapter: Option<CString>,
    info: Option<battery::Info>,
    samples: battery::Samples,
    /// Sony firmware has both devices. Retry discovery if its initial _STA timed out.
    sony: bool,
}
impl Power {
    fn read(&mut self, runtime: &mut Runtime, service: &Service) -> powerd::battery::Snapshot {
        let started = sys::clock();
        if let Some(s) = self.samples.cached(started) {
            return s;
        }
        if self.sony {
            for (device, hid, token) in [(&mut self.battery, c"PNP0C0A", BATTERY_DEVICE), (&mut self.adapter, c"ACPI0003", ADAPTER)] {
                if device.is_none() {
                    *device = first(runtime, hid);
                    if let Some(path) = device {
                        // If the watch cannot be installed, periodic samples still work.
                        println!("acpid: rediscovered {}: watch {:?}", show(path), runtime.watch(path, token));
                    }
                }
            }
        }
        let mut battery = None;
        if let Some(device) = &self.battery {
            let present = match integer(runtime, device, "_STA") {
                Ok(status) => status & 0x10 != 0,
                Err(acpi_runtime::NOT_FOUND) => true, // no _STA: presumed present
                Err(_) => false, // an EC timeout is not evidence of presence
            };
            if !present {
                self.info = None;
            } else {
                if self.info.is_none() {
                    self.info = runtime.evaluate(&path(device, "_BIF"), &[]).ok().and_then(|v| battery::Info::from_bif(&integers::<5>(&v)?));
                }
                let status = runtime.evaluate(&path(device, "_BST"), &[]).ok().and_then(|v| battery::Status::from_bst(&integers::<4>(&v)?));
                battery = self.info.zip(status);
            }
        }
        let adapter = self.adapter.as_ref().and_then(|device| integer(runtime, device, "_PSR").ok()).and_then(|v| match v { 0 => Some(false), 1 => Some(true), _ => None });
        self.samples.finish(service.start(), started, sys::clock(), battery, adapter)
    }
}

/// Sony's SPIC window, once set up: its ports and its line.
struct Spic {
    device: CString,
    irq: Handle,
    seat: Option<Seat>,
    bluetooth: bool,
    /// The key the last event pressed, and whether the jog dial's button is down.
    held: Option<u8>,
    middle: bool,
    logged: u32,
}
struct Window<'a>(&'a Platform);
impl spic::Io for Window<'_> {
    fn read(&mut self, offset: u16) -> u8 {
        self.0.io_read(SPIC_BASE + offset, 1).unwrap_or(0xff) as u8
    }
    fn write(&mut self, offset: u16, value: u8) {
        let _ = self.0.io_write(SPIC_BASE + offset, 1, value as u32);
    }
    fn delay_us(&mut self, us: u32) {
        self.0.stall_us(us.min(255) as u8);
    }
}
impl Spic {
    /// Sets the window at 0x1080 on line 11 through the device's `_SRS` unless `_CRS` already has it there, binds the
    /// line, turns its events on and Bluetooth's power as asked.
    fn start(runtime: &mut Runtime, host: &Platform, b: &Bootstrap, run: u64) -> Option<Self> {
        let device = first(runtime, c"SNY6001")?;
        let (Some(grant), true) = (b.handle("spic-irq"), host.has_ports(SPIC_BASE, spic::WINDOW)) else {
            println!("acpid: SPIC {} found, but no `spic-irq` grant or no ports 0x1080/0x20: left alone", show(&device));
            return None;
        };
        let placed = |current: &[resources::Resource]| {
            let base = current.iter().find_map(|r| match *r {
                resources::Resource::Io { minimum, .. } => Some(minimum),
                _ => None,
            });
            let line = current.iter().find_map(|r| match *r {
                resources::Resource::Irq { mask, flags } => Some((mask, flags)),
                _ => None,
            });
            (base, line)
        };
        let (base, line) = placed(&resources_of(runtime, &device, "_CRS").unwrap_or_default());
        if base != Some(SPIC_BASE) || line.map(|(mask, _)| mask) != Some(1 << SPIC_LINE) {
            let template = resources::io_and_irq(SPIC_BASE, spic::WINDOW as u8, SPIC_LINE);
            if let Err(status) = runtime.evaluate(&path(&device, "_SRS"), &[Arg::Buffer(&template)]) {
                println!("acpid: SPIC _SRS failed {status}");
                return None;
            }
        }
        let (base, line) = placed(&resources_of(runtime, &device, "_CRS").unwrap_or_default());
        let Some((mask, flags)) = line.filter(|_| base == Some(SPIC_BASE)) else {
            println!("acpid: SPIC's _CRS has no window at 0x1080 after its _SRS: left alone");
            return None;
        };
        if mask != 1 << SPIC_LINE {
            println!("acpid: SPIC's _CRS has lines {mask:#x}, not line 11: left alone");
            return None;
        }
        // IRQNoFlags is an edge, active high; otherwise bit 0 of the flags says edge.
        use dross_rt::abi::irq::{GIVEN, LEVEL};
        let level = flags.is_some_and(|f| f & 1 == 0);
        let irq = match sys::irq_bind_flags(grant, SPIC_LINE as u32, host.wake(), SPIC, 0, GIVEN | if level { LEVEL } else { 0 }) {
            Ok(irq) => irq,
            Err(error) => {
                println!("acpid: SPIC line 11 not bound: {error:?}");
                return None;
            }
        };
        let bluetooth = b.value("bluetooth") == Some("on");
        let mut window = Window(host);
        let result = spic::enable(&mut window).and_then(|()| spic::bluetooth(&mut window, bluetooth));
        if result.is_err() {
            println!("acpid: SPIC stayed busy; left alone");
            let _ = sys::close(irq);
            return None;
        }
        println!(
            "acpid: SPIC {} at 0x1080 on line 11 ({}); Bluetooth {}",
            show(&device),
            if level { "level" } else { "edge" },
            if bluetooth { "on, as asked" } else { "off" }
        );
        let seat = b.handle("seat").map(|seat| Seat::new(seat, "sony-spic", run));
        Some(Self { device, irq, seat, bluetooth, held: None, middle: false, logged: 0 })
    }
    fn interrupt(&mut self, host: &Platform) {
        let mut window = Window(host);
        let code = spic::Io::read(&mut window, 0);
        let kind = spic::Io::read(&mut window, spic::KIND);
        let event = spic::decode(code, kind);
        if self.logged < 64 {
            self.logged += 1;
            println!("acpid: SPIC {code:#04x} kind {kind:#04x}: {event:?}");
        }
        if let (Some(event), Some(seat)) = (event, &mut self.seat) {
            let mut report = [0u8; 8];
            match spic::input(event) {
                spic::Input::Key(usage) => {
                    let last = [0u8; 8];
                    report[2] = usage;
                    seat.keyboard(&report, &last);
                    self.held = Some(usage);
                }
                spic::Input::Release => {
                    if let Some(usage) = self.held.take() {
                        let mut last = [0u8; 8];
                        last[2] = usage;
                        seat.keyboard(&report, &last);
                    }
                    if core::mem::take(&mut self.middle) {
                        seat.mouse(0, 0, 0, 0);
                    }
                }
                spic::Input::Wheel { steps, middle } => {
                    self.middle = middle;
                    seat.mouse(if middle { 4 } else { 0 }, 0, 0, steps as i32);
                }
                spic::Input::Middle => {
                    self.middle = true;
                    seat.mouse(4, 0, 0, 0);
                }
                spic::Input::Nothing => {}
            }
        }
        let _ = sys::irq_ack(self.irq);
    }
    fn switch_bluetooth(&mut self, host: &Platform, on: bool) -> i32 {
        match spic::bluetooth(&mut Window(host), on) {
            Ok(()) => {
                self.bluetooth = on;
                println!("acpid: Bluetooth {}", if on { "on" } else { "off" });
                wire::DONE
            }
            Err(spic::Busy) => wire::EIO,
        }
    }
    fn stop(mut self, runtime: &mut Runtime, host: &Platform) {
        let quiet = spic::disable(&mut Window(host)).is_ok();
        let _ = sys::close(self.irq);
        let taken_down = runtime.evaluate(&path(&self.device, "_DIS"), &[]).is_ok();
        if let Some(seat) = &mut self.seat {
            let _ = seat.release_reset_hid(true, true, sys::after_ms(100));
        }
        println!(
            "acpid: SPIC {}; window {}",
            if quiet { "events off" } else { "stayed busy" },
            if taken_down { "taken down (_DIS)" } else { "left (no _DIS)" }
        );
    }
}

/// What a run serves once started.
struct Started {
    lid: Option<CString>,
    power: Power,
    thermal: Option<&'static CStr>,
    ec: bool,
    spic: Option<Spic>,
}

/// The EC that `_CRS` puts at 0x62/0x66 (the only ports `Platform`'s EC uses), at its `_GPE`.
fn take_ec(runtime: &mut Runtime) -> Result<bool> {
    let Some(device) = first(runtime, c"PNP0C09") else {
        println!("acpid: no embedded controller (PNP0C09)");
        return Ok(false);
    };
    let gpe = integer(runtime, &device, "_GPE")?;
    let ports: Vec<u16> = resources_of(runtime, &device, "_CRS")
        .unwrap_or_default()
        .iter()
        .filter_map(|r| match *r {
            resources::Resource::Io { minimum, .. } => Some(minimum),
            resources::Resource::FixedIo { base, .. } => Some(base),
            _ => None,
        })
        .collect();
    if ports.get(..2) != Some(&[0x62, 0x66][..]) || gpe > 0xff {
        println!("acpid: EC {} has ports {ports:x?} and GPE {gpe}, not 0x62/0x66: not taken", show(&device));
        return Ok(false);
    }
    runtime.install_ec(&device, gpe as u16)?;
    println!("acpid: EC {} owned: ports 0x62/0x66, GPE {gpe}", show(&device));
    Ok(true)
}

/// `%link=PATH:LINE` or `PATH:off`: the link set, and every function behind it told.
fn set_link(runtime: &mut Runtime, routing: &mut Routing, link: &str, line: Option<u8>) -> Result<()> {
    let device = CString::new(link).map_err(|_| INVALID_ARGUMENT)?;
    let listed = line.map(|line| links::possible(runtime, &device).map(|offered| offered >> line & 1 != 0));
    let (now, functions) = routing.set(runtime, &device, line)?;
    let told: Vec<String> = functions.iter().map(|f| format!("{} {}", dross_rt::pci::bdf_string(f.bdf()), f.line)).collect();
    match line {
        Some(line) => println!(
            "acpid: link {link} set to line {line} through its _SRS{}; its _CRS now says {now:?}; Interrupt Line of {told:?}",
            if listed == Some(Ok(false)) { " (not among the lines its _PRS lists)" } else { "" }
        ),
        None => println!("acpid: link {link} turned off through its _DIS; its _CRS now says {now:?}; Interrupt Line of {told:?}"),
    }
    Ok(())
}

/// The `%link` items, then a line for every function the BIOS left without one (the module's description), then
/// `routed` on `pci-routed`, whatever happened.
fn route_pci(runtime: &mut Runtime, b: &Bootstrap) {
    let routed = || {
        if let Some(channel) = b.handle("pci-routed") {
            let _ = sys::channel_write(channel, b"routed", &[]);
        }
    };
    let mut routing = match Routing::read(runtime) {
        Ok(routing) => routing,
        Err(status) => {
            println!("acpid: no PCI routing read ({status}): PCI interrupts stay as the BIOS left them");
            routed();
            return;
        }
    };
    println!(
        "acpid: PCI root bridge {}: {} _PRT entries, {} functions with a pin, {} without a line; the SCI on {:?}",
        show(&routing.bridge),
        routing.routes.len(),
        routing.functions.len(),
        routing.functions.iter().filter(|f| !f.routed()).count(),
        routing.sci
    );
    if let Some(items) = b.value("link") {
        for item in items.split(',') {
            let parsed = item.rsplit_once(':').and_then(|(link, line)| match line {
                "off" => Some((link, None)),
                line => Some((link, Some(line.parse::<u8>().ok().filter(|l| *l < 16)?))),
            });
            match parsed.map(|(link, line)| (link, set_link(runtime, &mut routing, link, line))) {
                Some((_, Ok(()))) => {}
                Some((link, Err(status))) => println!("acpid: link {link} not set: {status}"),
                None => println!("acpid: %link item {item:?} is not PATH:LINE or PATH:off"),
            }
        }
    }
    let (mut given, mut set, mut left) = (0, 0, 0);
    for outcome in routing.route_unrouted(runtime) {
        let at = |f: &links::Function| format!("acpid: {} pin {}", dross_rt::pci::bdf_string(f.bdf()), f.pin_name());
        let named = |link: &Option<CString>| String::from(link.as_deref().map_or("(a fixed interrupt)", show));
        match outcome {
            Outcome::Recorded { function, link, line } => {
                given += 1;
                println!("{}: link {} is on line {line}; its Interrupt Line said {}, now {line}", at(&function), named(&link), function.line);
            }
            Outcome::Routed { function, link, line } => {
                (given, set) = (given + 1, set + 1);
                println!(
                    "{}: link {} was off; set to line {line} through its _SRS, which its _CRS reads back; its Interrupt Line said {}, now {line}",
                    at(&function),
                    show(&link),
                    function.line
                );
            }
            Outcome::NoEntry { function } => {
                left += 1;
                println!("{}: no entry in the _PRT; left without a line", at(&function));
            }
            Outcome::NoLine { function, link, possible } => {
                left += 1;
                println!(
                    "{}: link {} offers lines {possible:#06x}, none another link or the SCI is on (none known level-triggered); left without a line",
                    at(&function),
                    named(&link)
                );
            }
            Outcome::NotTaken { function, link, line, now } => {
                left += 1;
                println!("{}: link {} given line {line} through its _SRS, but its _CRS says {now:?}; left without a line", at(&function), show(&link));
            }
            Outcome::Failed { function, link, status } => {
                left += 1;
                println!("{}: link {}: failed {status}; left without a line", at(&function), named(&link));
            }
        }
    }
    println!("acpid: PCI interrupts routed: {given} functions given a line ({set} links set), {left} left without");
    routed();
}

fn start(runtime: &mut Runtime, host: &Platform, b: &Bootstrap, sony: bool, service: &Service) -> Result<Started> {
    // The SCI's line has its owner (load_namespace bound it): the firmware may raise it from here on.
    let entered = runtime.enter_acpi_mode()?;
    println!("acpid: ACPI mode {}", if entered { "entered through the FADT's SMI command" } else { "was already on" });
    let ec = take_ec(runtime)?;
    runtime.initialize_namespace()?;
    println!("acpid: device namespace initialized");
    runtime.install_power_button()?;
    let lid = first(runtime, c"PNP0C0D");
    let mut power = Power { battery: first(runtime, c"PNP0C0A"), adapter: first(runtime, c"ACPI0003"), info: None, samples: battery::Samples::default(), sony };
    // The VAIO's one thermal zone; QEMU's tables have none.
    let thermal = sony.then_some(c"\\_TZ.ATF0").filter(|zone| runtime.evaluate(&path(zone, "_TMP"), &[]).is_ok());
    for (device, token) in [(&lid, LID), (&power.battery, BATTERY_DEVICE), (&power.adapter, ADAPTER)] {
        if let Some(device) = device {
            runtime.watch(device, token)?;
        }
    }
    if let Some(zone) = thermal {
        runtime.watch(zone, THERMAL)?;
    }
    if let Some(device) = &lid {
        println!("acpid: lid {}: {}", show(device), lid_text(integer(runtime, device, "_LID")));
    }
    let snapshot = power.read(runtime, service);
    println!(
        "acpid: battery {} adapter {}: {snapshot:?}",
        power.battery.as_deref().map_or("none", show),
        power.adapter.as_deref().map_or("none", show)
    );
    if let Some(zone) = thermal {
        log_thermal(runtime, zone);
    }
    let spic = if sony { Spic::start(runtime, host, b, service.start()) } else { None };
    Ok(Started { lid, power, thermal, ec, spic })
}

fn lid_text(value: Result<u64>) -> String {
    match value {
        Ok(0) => "closed".into(),
        Ok(_) => "open".into(),
        Err(status) => format!("_LID failed {status}"),
    }
}
fn log_thermal(runtime: &mut Runtime, zone: &CStr) {
    let celsius = |name: &str, runtime: &mut Runtime| {
        integer(runtime, zone, name).map_or(String::from("?"), |dk| format!("{}.{} C", (dk as i64 - 2732) / 10, (dk as i64 - 2732).rem_euclid(10)))
    };
    let (now, critical) = (celsius("_TMP", runtime), celsius("_CRT", runtime));
    println!("acpid: thermal zone {}: {now} (critical {critical})", show(zone));
}

/// On the VAIO: until USB is taken from the BIOS, the EC is the BIOS's emulation's too. False if a stop came first.
///
/// The SCI's line is bound by now, and on the VAIO the USB controllers starting meanwhile share it. Every wake here
/// answers it at once: ACPI mode is not on yet, so the firmware raises no SCI and the interrupt was another device's.
/// This wait takes the SCI's bit off the notification, so the loop after it never sees that interrupt; unanswered,
/// it kept line 9 shut for the whole session (vaio-c1msx desktop-1, 2026-12-12: 0.0 interrupts/s on line 9, usbd on
/// its timer).
fn wait_for_usb(channel: Handle, host: &Platform, service: &Service) -> bool {
    let wake = host.wake();
    let _ = sys::channel_bind(channel, wake, BIOS_USB);
    let started = sys::clock();
    let mut said = started;
    println!("acpid: waiting for bios-usb before touching the EC or asking for ACPI mode (vaio/HARDWARE.md quirk 2)");
    loop {
        let mut bytes = [0u8; 64];
        match sys::channel_read(channel, &mut bytes, &mut [], 0) {
            Ok((length, _)) => {
                println!(
                    "acpid: bios-usb said {:?} after {} ms: USB is the USB drivers', the EC is safe to use",
                    core::str::from_utf8(&bytes[..length]).unwrap_or("(bytes)"),
                    (sys::clock() - started) / 1_000_000
                );
                return true;
            }
            Err(Error::ShouldWait | Error::TimedOut) => {}
            Err(error) => {
                println!("acpid: bios-usb ended ({error:?}) before USB was taken from the BIOS; still waiting for a stop");
                loop {
                    if service.stop_requested() {
                        return false;
                    }
                    let _ = sys::notify_wait(wake, sys::after_ms(LOOK_MS));
                    host.answer_sci();
                }
            }
        }
        if service.stop_requested() {
            return false;
        }
        if sys::clock() - said >= 10_000_000_000 {
            said = sys::clock();
            println!("acpid: still waiting for bios-usb ({} s)", (said - started) / 1_000_000_000);
        }
        let _ = sys::notify_wait(wake, sys::after_ms(LOOK_MS));
        host.answer_sci();
    }
}

/// A private request/reply channel: each request answered on the same channel; a channel whose peer has gone is
/// forgotten.
fn serve(channel: &mut Option<Handle>, mut answer: impl FnMut(&[u8], usize) -> Option<Vec<u8>>) {
    let Some(handle) = *channel else { return };
    let mut bytes = [0u8; 32];
    loop {
        match sys::channel_read(handle, &mut bytes, &mut [], 0) {
            Ok((length, handles)) => match answer(&bytes[..length], handles) {
                Some(reply) => {
                    let _ = sys::channel_write(handle, &reply, &[]);
                }
                None => println!("acpid: a request of {length} bytes nobody knows"),
            },
            Err(Error::ShouldWait | Error::TimedOut) => return,
            Err(error) => {
                println!("acpid: a client channel ended: {error:?}");
                *channel = None;
                return;
            }
        }
    }
}

pub fn run(b: &Bootstrap, pci: &Pci, machine: &str) -> i32 {
    let sony = machine == "sony-c1msx";
    let identity: [(u16, u16, u16, &str); 2] = if sony {
        [(0x1279, 0x0395, 0x0000, "Transmeta northbridge at 00:00.0"), (0x10b9, 0x1533, 0x0038, "ALi M1533 at 00:07.0")]
    } else {
        [(0x8086, 0x1237, 0x0000, "i440FX at 00:00.0"), (0x8086, 0x7000, 0x0008, "PIIX3 at 00:01.0")]
    };
    for (vendor, device, bdf, what) in identity {
        if pci.find(vendor, device, 0) != Ok(bdf) {
            println!("acpid: not a {machine}: no {what}");
            crate::ready(b, INVALID_ARGUMENT, false, false);
            return 1;
        }
    }
    let service = Service::from(b);
    let run = service.start();
    let host: &'static Platform = Box::leak(Box::new(Platform::from_bootstrap(b)));
    let wake = host.wake();
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP);
    }
    host.begin_startup(STARTUP_MS);
    let mut runtime = match Runtime::new(host, false) {
        Ok(runtime) => runtime,
        Err(status) => {
            println!("acpid: interpreter initialization failed {status}");
            crate::ready(b, status, false, false);
            return 1;
        }
    };
    if let Err(status) = runtime.load_namespace() {
        println!("acpid: namespace load failed {status}");
        crate::ready(b, status, false, false);
        return 1;
    }
    for state in [3, 4, 5] {
        println!("acpid: S{state} sleep types {:?}", runtime.sleep_types(state));
    }
    route_pci(&mut runtime, b);
    // init sends on `bios-usb` once a boot, and this run reads it; a restart waiting for it waited for good (vaio-c1msx
    // desktop-f7e83-3, 2026-12-12: battery and AC gone for the session). A run asks for ACPI mode only after the
    // message, and a stop leaves the mode on, so a later run that finds it on knows USB was taken from the BIOS. The
    // first run waits whatever the mode says: the VAIO's BIOS starts without it (every boot logs "entered").
    let taken_before = run > 1 && runtime.acpi_mode_on() == Ok(true);
    match b.handle("bios-usb") {
        Some(_) if taken_before => {
            println!("acpid: run {run}, and ACPI mode is on: an earlier run had bios-usb, so this one does not wait for it");
        }
        Some(channel) => {
            if !wait_for_usb(channel, host, &service) {
                println!("acpid: stopped (run {run}) before USB was taken from the BIOS; nothing started");
                return 0;
            }
            host.begin_startup(STARTUP_MS);
        }
        None if sony => {
            println!("acpid: no bios-usb channel: the EC is not touched until USB is taken from the BIOS (quirk 2)");
            crate::ready(b, INVALID_ARGUMENT, true, false);
            return 1;
        }
        None => {}
    }
    let mut started = match start(&mut runtime, host, b, sony, &service) {
        Ok(started) => started,
        Err(status) => {
            println!("acpid: firmware initialization failed {status}");
            crate::ready(b, status, true, runtime.namespace_initialized());
            let _ = runtime.quiesce();
            return 1;
        }
    };
    host.startup_complete();
    let (reads, writes) = host.pci_counts();
    println!("acpid: firmware ready (run {run}): {reads} PCI configuration reads and {writes} writes so far, all through pcid");
    crate::ready(b, 0, true, true);

    // A missing vector, RTC or Sony mailbox disables only S3, not ordinary
    // firmware service (including EC, battery and power button).
    let mut control = if (!sony || host.sony_mailbox()) && runtime.sleep_types(3).is_ok() {
        crate::control::Control::new(b, host, &runtime).ok().flatten()
    } else { None };
    if let Some(ch) = b.handle("control") {
        if control.is_some() {
            if sys::channel_bind(ch, wake, 1 << 14).is_err() { control = None; }
        }
        println!("acpid: S3 preparation {}", if control.is_some() { "available" } else { "unavailable" });
    }
    let mut ec_sleep = sleep::Owner::new(b, wake);
    let events = b.handle("events");
    let mut battery_channel = b.handle("battery");
    let mut brightness = b.handle("brightness").filter(|_| sony && started.ec);
    let mut bluetooth = b.handle("bluetooth").filter(|_| started.spic.is_some());
    let mut camera = b.handle("camera").filter(|_| started.spic.is_some());
    for (channel, bit) in [(battery_channel, BATTERY), (brightness, BRIGHTNESS), (bluetooth, BLUETOOTH), (camera, CAMERA)] {
        if let Some(channel) = channel {
            let _ = sys::channel_bind(channel, wake, bit);
        }
    }
    let mut look = sys::after_ms(LOOK_MS);
    let mut unannounced = 0u64;
    loop {
        let bits = sys::notify_wait(wake, look).unwrap_or(0);
        if let Some(control) = &mut control { control.step(&mut runtime); }
        let firmware_running = control.as_ref().is_none_or(|c| c.running());
        let bits = ec_sleep.service(&mut runtime, host, &mut started, bits, firmware_running);
        if !firmware_running {
            look = sys::after_ms(10);
            continue;
        }
        if ec_sleep.parked() {
            // No battery/brightness/SPIC work until explicit reactivation. Keep control
            // responsive without consuming a live-restart request while the grants are parked.
            look = sys::after_ms(LOOK_MS);
            continue;
        }
        if service.stop_requested() {
            stop(runtime, host, started, run);
            return 0;
        }
        let interrupt = bits & SCI_BIT != 0;
        if interrupt || sys::clock() >= look {
            if host.service_sci(interrupt) && !interrupt {
                unannounced += 1;
                if unannounced.is_power_of_two() {
                    println!("acpid: an ACPI event found without an interrupt ({unannounced} so far)");
                }
            }
            look = sys::after_ms(LOOK_MS);
        }
        runtime.drain_work();
        for (token, value) in host.take_notices() {
            match token {
                LID => {
                    let state = started.lid.as_ref().map(|device| integer(&mut runtime, device, "_LID"));
                    println!("acpid: lid Notify {value:#x}: {}", state.map_or(String::from("?"), lid_text));
                    if let (Some(Ok(open)), Some(events)) = (state, events) {
                        let record = Event::Lid { closed: open == 0 }.encode();
                        if let Err(error) = sys::channel_write(events, &record, &[]) {
                            println!("acpid: lid event delivery failed {error:?}");
                        }
                    }
                }
                BATTERY_DEVICE | ADAPTER => {
                    started.power.samples.invalidate();
                    if token == BATTERY_DEVICE && value != 0x80 {
                        started.power.info = None;
                    }
                    if token == ADAPTER {
                        let online = started.power.adapter.as_ref().map(|device| integer(&mut runtime, device, "_PSR"));
                        println!("acpid: adapter Notify {value:#x}: _PSR {online:?}");
                    } else {
                        println!("acpid: battery Notify {value:#x}");
                    }
                }
                THERMAL => {
                    if let Some(zone) = started.thermal {
                        log_thermal(&mut runtime, zone);
                    }
                }
                _ => {}
            }
        }
        serve(&mut battery_channel, |bytes, handles| {
            let sequence = powerd::smc::parse_request(bytes, handles)?;
            Some(powerd::smc::reply(sequence, started.power.read(&mut runtime, &service)).to_vec())
        });
        serve(&mut brightness, |bytes, handles| {
            let request = wire::brightness_request(bytes, handles)?;
            let result = runtime.with_global_lock(LOCK_MS, || match request {
                wire::Request::Query => host.ec_read(0x96).map(wire::backlight_percent),
                wire::Request::Set(percent) => host.ec_write(0x96, wire::backlight(percent)).map(|()| percent),
            });
            Some(match result {
                Ok(Ok(percent)) => wire::brightness_reply(wire::DONE, percent).to_vec(),
                _ => wire::brightness_reply(wire::EIO, 0).to_vec(),
            })
        });
        if let Some(spic) = &mut started.spic {
            if bits & SPIC != 0 {
                spic.interrupt(host);
            }
            if let Some(seat) = &mut spic.seat {
                let _ = seat.flush();
            }
            serve(&mut bluetooth, |bytes, handles| {
                Some(match wire::bluetooth_request(bytes, handles)? {
                    wire::Request::Query => wire::bluetooth_reply(wire::DONE, spic.bluetooth),
                    wire::Request::Set(on) => {
                        let status = spic.switch_bluetooth(host, on == 1);
                        wire::bluetooth_reply(status, spic.bluetooth)
                    }
                }
                .to_vec())
            });
            serve(&mut camera, |bytes, handles| {
                let call = wire::camera_request(bytes, handles)?;
                Some(match spic::camera(&mut Window(host), call.command, call.argument, call.value) {
                    Some(Ok(answer)) => wire::camera_reply(wire::DONE, answer),
                    Some(Err(spic::Busy)) => wire::camera_reply(wire::EIO, 0),
                    None => wire::camera_reply(wire::EINVAL, 0),
                }
                .to_vec())
            });
        }
    }
}

/// Nothing left asking on the line: every GPE and fixed event off and clear, the SPIC quiet, then the line let go
/// (the runtime's drop). ACPI mode stays on.
fn stop(mut runtime: Runtime, host: &Platform, started: Started, run: u64) {
    let quiet = runtime.quiesce();
    if let Some(spic) = started.spic {
        spic.stop(&mut runtime, host);
    }
    let (reads, writes) = host.pci_counts();
    drop(runtime);
    println!(
        "acpid: stopped (run {run}): GPEs and fixed events {}, ACPI mode left on; {reads} PCI configuration reads and {writes} writes, all through pcid",
        if quiet.is_ok() { "off and clear" } else { "NOT all off" }
    );
}
