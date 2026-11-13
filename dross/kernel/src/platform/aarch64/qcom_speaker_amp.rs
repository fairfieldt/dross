// SPDX-License-Identifier: GPL-2.0-only
//! The OnePlus 6 speaker amplifier (one MAX98927L on GENI4 I2C, address 0x3a,
//! reset GPIO69) and the QUAT MI2S RX pads (GPIO58 bit clock, 59 word select,
//! 61 SD1), for the ADSP speaker test tone only.
//!
//! Order, as R11 max98927_i2c_probe and Linux sdm845-oneplus-common.dtsi:
//! GENI SE4 votes (qcom_audio::speaker_power, under the ADSP lease), I2C pads
//! GPIO89/90 to qup4 (R11 qupv3_se4_i2c_active: 2 mA, no bias), reset pulse
//! GPIO69 low 10 ms / high 5 ms (R11 max98927_reset), GENI FIFO controller,
//! then qcom_audio::max98927::prepare_tone with the amplifier disabled. The
//! I2S pads go to qua_mi2s (Linux quat_mi2s_active, quat_mi2s_sd1_active) just
//! before the AFE port starts and back to their boot values afterwards. GPIO60
//! (SD0, the amplifier's feedback line to the SoC) is never touched.
//!
//! For the diagnostic: `sample_pads` reads the three I2S pads' input bits
//! (read only) and `diagnostic` the amplifier's status registers.
//!
//! Pads and tiles: R11 pinctrl-sdm845-v2.c (the FDT's qcom,sdm845-pinctrl-v2):
//! TLMM 0x3400000 + tile + 0x1000 x gpio; CTL bits pull 1:0, function 5:2,
//! drive 8:6, OE 9; IO bit 1 is the output level. No interrupt configuration
//! is written and a pad routed to an interrupt is refused.
//!
//! The bus only carries the reads and the fixed writes of
//! qcom_audio::max98927's tone fence. Everything is kept until reset; any
//! failure leaves the amplifier disabled as far as the bus still allows.
use alloc::sync::Arc;
use core::cell::Cell;
use dross_abi::{Error, io};
use qcom_audio::{max98927, speaker_bus::{self, Fence}, speaker_diag};
use qcom_geni::{I2c, i2c};
use qcom_platform::{
    self as common, Registers,
    geni::{Engine, PerformanceBank},
};
use spin::Mutex;

const SE: u64 = 0x890000;
const WRAPPER: u64 = 0x8c0000;
/// GIC INTID of GENI4's SPI 605 (held masked: the bus is polled).
const SOURCE: u32 = 637;
const GPIO69: u64 = 0x3545000; // EAST
const GPIO89: u64 = 0x3d59000; // SOUTH
const GPIO90: u64 = 0x3d5a000; // SOUTH
const GPIO58: u64 = 0x393a000; // NORTH
const GPIO59: u64 = 0x393b000; // NORTH
const GPIO61: u64 = 0x393d000; // NORTH
const PADS: [u64; 6] = [GPIO89, GPIO90, GPIO69, GPIO58, GPIO59, GPIO61];
const I2C_SOURCE_HZ: u64 = 19_200_000;
/// CTL values. qup4 is function 2 on GPIO89 and 3 on GPIO90; qua_mi2s is 1.
const CTL_QUP4_89: u32 = 2 << 2;
const CTL_QUP4_90: u32 = 3 << 2;
/// Linux speaker_default: gpio, 16 mA, pull-up, output.
const CTL_RESET: u32 = 1 << 9 | 7 << 6 | 3;
/// Linux quat_mi2s_active: qua_mi2s, 8 mA, no bias, output-high (clock, WS);
/// quat_mi2s_sd1_active: qua_mi2s, 8 mA, no bias (SD1).
const CTL_I2S_CLOCK: u32 = 1 << 9 | 3 << 6 | 1 << 2;
const CTL_I2S_DATA: u32 = 3 << 6 | 1 << 2;

struct Admitted(());
static ADMITTED: Mutex<Option<Admitted>> = Mutex::new(None);

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u32]) -> bool {
    n.property(name)
        .is_some_and(|p| p.value.len() == v.len() * 4 && p.value.chunks_exact(4).zip(v).all(|(a, b)| a == b.to_be_bytes()))
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn enabled(n: &fdt::node::FdtNode<'_, '_>) -> bool {
    matches!(n.property("status").and_then(|p| p.as_str()), None | Some("ok" | "okay"))
}
fn phandle(tree: &fdt::Fdt<'_>, n: &fdt::node::FdtNode<'_, '_>) -> Result<u32, Error> {
    let id = n
        .property("phandle")
        .and_then(|p| p.as_usize())
        .filter(|v| *v != 0 && *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)? as u32;
    if tree.all_nodes().filter(|n| cells(n, "phandle", &[id])).count() != 1 {
        return Err(Error::NotSupported);
    }
    Ok(id)
}
/// The handed FDT's stock nodes: SDM845 v2 TLMM, GENI4 I2C with exactly one
/// enabled maxim,max98927L@3a in mono mode with reset GPIO69 and no supply, and
/// no RAM over any page this owns.
fn admit(tree: &fdt::Fdt<'_>) -> Result<Admitted, Error> {
    let get = |p| tree.find_node(p).ok_or(Error::NotSupported);
    let root = get("/")?;
    let se = get("/soc/i2c@890000")?;
    let tlmm = get("/soc/pinctrl@03400000")?;
    let tid = phandle(tree, &tlmm)?;
    let amp = se.children().next().ok_or(Error::NotSupported)?;
    if !compatible(&root, "qcom,sdm845")
        || !compatible(&se, "qcom,i2c-geni")
        || !enabled(&se)
        || !cells(&se, "reg", &[SE as u32, 0x4000])
        || !cells(&se, "interrupts", &[0, 605, 0])
        || !compatible(&tlmm, "qcom,sdm845-pinctrl-v2")
        || !cells(&tlmm, "reg", &[0x3400000, 0xc00000, 0x179900f0, 0x60])
        || se.children().count() != 1
        || amp.name != "max98927@3a"
        || !compatible(&amp, "maxim,max98927L")
        || !enabled(&amp)
        || !cells(&amp, "reg", &[0x3a])
        || !cells(&amp, "mono_stereo_mode", &[0])
        || !cells(&amp, "maxim,98927-reset-gpio", &[tid, 69, 0])
        || amp.properties().any(|p| {
            !matches!(p.name, "status" | "maxim,98927-reset-gpio" | "mono_stereo_mode" | "reg" | "compatible" | "phandle" | "linux,phandle")
        })
    {
        return Err(Error::NotSupported);
    }
    for (p, n) in PADS.iter().map(|&p| (p, 4096)).chain([(SE, 0x4000), (WRAPPER, 0x6000)]) {
        if crate::mem::overlaps_ram(p, n) || crate::mem::allocator_overlaps_releasable(p, n)? {
            return Err(Error::AccessDenied);
        }
    }
    Ok(Admitted(()))
}
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let a = admit(tree)?;
    let mut s = ADMITTED.lock();
    if s.is_some() {
        return Err(Error::Busy);
    }
    *s = Some(a);
    Ok(())
}
/// No user mapping of the SE, the wrapper or these pad pages once admitted.
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if ADMITTED.lock().is_none() {
        return false;
    }
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    // GCC 0x117000 holds the SE4 branches and RCG the kernel reads.
    PADS.iter().map(|&p| (p, 4096)).chain([(SE, 0x4000), (0x117000, 4096)]).any(|(p, n)| base < p + n && end > p)
}

/// GENI4 register access through qcom_audio::speaker_bus's fence (host-tested
/// against the real qcom-geni engine in tests/speaker_bus.rs).
struct Pio<'a> {
    se: u64,
    check: &'a dyn Fn() -> Result<(), Error>,
    irq: &'a crate::irq::MaskedInterrupt,
    fence: Cell<Fence>,
    /// The last access the fence refused, for the failure line.
    refused: &'a Cell<Option<(u32, u32)>>,
}
impl<'a> Pio<'a> {
    fn new(check: &'a dyn Fn() -> Result<(), Error>, irq: &'a crate::irq::MaskedInterrupt, refused: &'a Cell<Option<(u32, u32)>>) -> Self {
        Self { se: crate::mem::map_mmio(SE, 0x4000), check, irq, fence: Cell::new(Fence::default()), refused }
    }
    fn guard(&self) -> qcom_geni::Result<()> {
        (self.check)().and_then(|()| self.irq.verify_disabled()).map_err(|_| qcom_geni::Error::Timeout)
    }
}
impl qcom_geni::Registers for Pio<'_> {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        if !speaker_bus::read_allowed(o) {
            self.refused.set(Some((o, 0)));
            return Err(qcom_geni::Error::Mapping);
        }
        self.guard()?;
        io::device_fence();
        let v = io::read32(self.se + u64::from(o));
        io::device_fence();
        let mut fence = self.fence.get();
        fence.read(o, v);
        self.fence.set(fence);
        Ok(v)
    }
    fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
        let mut fence = self.fence.get();
        let allowed = fence.write(o, v);
        self.fence.set(fence);
        if !allowed {
            self.refused.set(Some((o, v)));
            return Err(qcom_geni::Error::Mapping);
        }
        self.guard()?;
        io::write32(self.se + u64::from(o), v);
        io::device_fence();
        Ok(())
    }
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    fn pause(&mut self) {
        core::hint::spin_loop()
    }
}

/// What the tone path holds: masked IRQ637, the GENI protocol state, the pad
/// values found at boot. Pinned in a static until reset; never dropped.
struct Held {
    irq: crate::irq::MaskedInterrupt,
    /// None until the controller attached: no amplifier register was written.
    protocol: Option<i2c::ControllerState>,
    /// CTL and IO of GPIO58, 59, 61 before qua_mi2s.
    i2s: [[u32; 2]; 3],
}
static HELD: Mutex<Option<Arc<Mutex<Held>>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug)]
pub(super) struct Prepared {
    pub revision: u8,
}
/// The step that refused, named on the console.
#[derive(Clone, Copy, Debug)]
pub(super) struct Refusal {
    pub gate: &'static str,
    pub error: Error,
}
impl core::fmt::Display for Refusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?} at {}", self.error, self.gate)
    }
}
trait Gate<T> {
    fn at(self, gate: &'static str) -> Result<T, Refusal>;
}
impl<T> Gate<T> for Result<T, Error> {
    fn at(self, gate: &'static str) -> Result<T, Refusal> {
        self.map_err(|error| Refusal { gate, error })
    }
}
fn ce(e: common::Error) -> Error {
    match e {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        _ => Error::Busy,
    }
}
/// GENI engine refusals keep their kind (the old mapping turned all but a
/// timeout into AccessDenied, which hid which condition refused).
fn geni(e: qcom_geni::Error) -> Error {
    match e {
        qcom_geni::Error::Timeout => Error::TimedOut,
        qcom_geni::Error::Unsupported => Error::NotSupported,
        qcom_geni::Error::Busy => Error::Busy,
        qcom_geni::Error::Mapping => Error::AccessDenied,
        _ => Error::InvalidArgs,
    }
}
fn ge(e: qcom_audio::Error) -> Error {
    match e {
        qcom_audio::Error::Transport(t) => geni(t),
        qcom_audio::Error::Timeout => Error::TimedOut,
        qcom_audio::Error::Active => Error::Busy,
        _ => Error::AccessDenied,
    }
}
fn pad(base: u64, offset: u64) -> u64 {
    crate::mem::map_mmio(base, 4096) + offset
}
fn delay(ms: u64, check: &dyn Fn() -> Result<(), Error>) -> Result<(), Error> {
    let end = crate::time::now_ns().saturating_add(ms * 1_000_000);
    for n in 0..50_000_000u32 {
        if n % 1024 == 0 {
            check()?;
        }
        if crate::time::now_ns() >= end {
            return check();
        }
        core::hint::spin_loop();
    }
    Err(Error::TimedOut)
}
/// SE4 clock source: selector 0, 19.2 MHz CXO, controller running (as the
/// touch controller requires before attaching).
fn source_ok(gcc: &impl Registers) -> Result<(), Error> {
    let se = crate::mem::map_mmio(SE, 0x4000);
    let root = common::geni::observe_clock(gcc, Engine::Speaker4).map_err(ce)?;
    if !root.controller_running() || io::read32(se + 0x7c) != 0 {
        return Err(Error::Busy);
    }
    let bank = if root.dfs & 1 == 0 {
        PerformanceBank { configuration: root.configuration, m: root.m, n: root.n }
    } else {
        let o = common::geni::performance_offsets(0).map_err(ce)?;
        let r = Engine::Speaker4.root();
        PerformanceBank {
            configuration: gcc.read(common::Block::Gcc, r + o[0]).map_err(ce)?,
            m: gcc.read(common::Block::Gcc, r + o[1]).map_err(ce)?,
            n: gcc.read(common::Block::Gcc, r + o[2]).map_err(ce)?,
        }
    };
    if !bank.cxo_19m2() {
        return Err(Error::NotSupported);
    }
    Ok(())
}
/// The SE4 fields attach depends on, read raw (fenced reads only).
fn se4_state(pio: &Pio<'_>) -> alloc::string::String {
    use qcom_geni::Registers;
    let r = |o| pio.read32(o).map_or(alloc::format!("{o:#x}?"), |v| alloc::format!("{v:x}"));
    alloc::format!(
        "fw={} if_disable={} dma={} gsi={} tx_param={} rx_param={} status={} txfifo={} rxfifo={}",
        r(0x68), r(0x64), r(0x258), r(0xe18), r(0xe24), r(0xe28), r(0x40), r(0x800), r(0x804)
    )
}
/// Run `f` on the attached amplifier bus; `check` (the caller's guard) runs
/// before every register access. Busy if the controller never attached.
/// An amplifier bus failure: the engine/amplifier error and the access in
/// flight (an I2C NACK or engine error on that transfer, or a read-back that
/// disagreed, as `error` says).
#[derive(Clone, Copy, Debug)]
pub(super) struct Fault {
    pub error: qcom_audio::Error,
    pub access: Option<max98927::Access>,
    pub transfer: u32,
}
impl core::fmt::Display for Fault {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use qcom_audio::Error as E;
        let what = match self.error {
            E::Transport(qcom_geni::Error::Nack) => "I2C NACK",
            E::Transport(qcom_geni::Error::Poisoned) => "bus poisoned by an earlier failure",
            E::Transport(_) => "I2C transfer failed",
            E::Readback => "read-back disagreed",
            E::Active => "enable bit still set",
            _ => "amplifier",
        };
        write!(f, "{what} ({:?})", self.error)?;
        match self.access {
            Some(a) => write!(f, " on {a}, transfer {}", self.transfer),
            None => f.write_str(", no transfer"),
        }
    }
}
impl Fault {
    fn kernel(&self) -> Error {
        ge(self.error)
    }
}
fn with_bus<T>(
    held: &mut Held,
    check: &dyn Fn() -> Result<(), Error>,
    f: impl FnOnce(&mut dyn I2c) -> qcom_audio::Result<T>,
) -> Result<T, Fault> {
    let Held { irq, protocol, .. } = held;
    let refused = Cell::new(None);
    let state = protocol.as_mut().ok_or(Fault { error: qcom_audio::Error::Busy, access: None, transfer: 0 })?;
    let mut bus = max98927::Traced::new(state.with_io(Pio::new(check, irq, &refused)));
    let result = f(&mut bus);
    result.map_err(|error| {
        let fault = Fault { error, access: bus.last, transfer: bus.accesses };
        crate::println!("speaker-amp: bus {fault}, refused access {:x?}", refused.get());
        fault
    })
}
/// Linux-style engine recovery after a failed transfer (qcom-geni recover).
fn recover(held: &mut Held, check: &dyn Fn() -> Result<(), Error>) -> Result<(), Error> {
    let Held { irq, protocol, .. } = held;
    let refused = Cell::new(None);
    let state = protocol.as_mut().ok_or(Error::Busy)?;
    let result = state.with_io(Pio::new(check, irq, &refused)).recover().map_err(geni);
    crate::println!("speaker-amp: GENI4 recovery {result:?}, refused access {:x?}", refused.get());
    result
}
struct Dyn<'a>(&'a mut dyn I2c);
impl I2c for Dyn<'_> {
    fn write(&mut self, a: u8, b: &[u8]) -> qcom_geni::Result<()> {
        self.0.write(a, b)
    }
    fn write_read(&mut self, a: u8, b: &[u8], r: &mut [u8]) -> qcom_geni::Result<()> {
        self.0.write_read(a, b, r)
    }
}

/// Speaker power, pads, reset pulse, GENI controller and the muted R11 setup.
/// Once per boot, under the process's ADSP lease and the caller's guard. The
/// refusal names the step.
pub(super) fn prepare(process: &Arc<crate::process::Process>, check: &dyn Fn() -> Result<(), Error>) -> Result<Prepared, Refusal> {
    if ADMITTED.lock().is_none() {
        return Err(Error::NotSupported).at("FDT admission");
    }
    if HELD.lock().is_some() {
        return Err(Error::Busy).at("second set-up");
    }
    check().at("guard")?;
    let irq = crate::irq::MaskedInterrupt::claim(SOURCE, check).at("IRQ637 claim")?;
    super::qcom_power::adsp_speaker_hold(process).at("SE4 votes")?;
    let gcc = super::qcom_power::KernelRegisters;
    source_ok(&gcc).at("SE4 clock source")?;
    let mut pads = [[0u32; 3]; 6];
    for (i, &base) in PADS.iter().enumerate() {
        for (j, o) in [0u64, 4, 8].into_iter().enumerate() {
            check().at("guard")?;
            pads[i][j] = io::read32(pad(base, o));
        }
    }
    // CTL 0x1 (GPIO, input, 2 mA, pull-down) is the TLMM reset value: no boot
    // stage touches these pads; Android's kernel muxes them.
    crate::println!(
        "speaker-amp: pads before ctl/io/intr 89={:x}/{:x}/{:x} 90={:x}/{:x}/{:x} 69={:x}/{:x}/{:x} 58={:x} 59={:x} 61={:x}",
        pads[0][0], pads[0][1], pads[0][2], pads[1][0], pads[1][1], pads[1][2], pads[2][0], pads[2][1], pads[2][2],
        pads[3][0], pads[4][0], pads[5][0]
    );
    // R11 PINGROUP intr_enable_bit 0 and dir_conn_en_bit 8: never take a routed pad.
    if pads.iter().any(|p| p[2] & 0x101 != 0) {
        return Err(Error::Busy).at("pad interrupt routing");
    }
    let held = Arc::new(Mutex::new(Held {
        irq,
        protocol: None,
        i2s: [[pads[3][0], pads[3][1]], [pads[4][0], pads[4][1]], [pads[5][0], pads[5][1]]],
    }));
    *HELD.lock() = Some(held.clone());
    let mut h = held.lock();
    // I2C pads: function qup4, 2 mA, no bias; OE kept.
    check().at("guard")?;
    io::write32(pad(GPIO89, 0), (pads[0][0] & !0x1ff) | CTL_QUP4_89);
    io::write32(pad(GPIO90, 0), (pads[1][0] & !0x1ff) | CTL_QUP4_90);
    io::device_fence();
    // R11 max98927_reset: output low 10 ms, then high 5 ms.
    io::write32(pad(GPIO69, 4), 0);
    io::write32(pad(GPIO69, 0), CTL_RESET);
    io::device_fence();
    delay(10, check).at("guard (reset low)")?;
    io::write32(pad(GPIO69, 4), 2);
    io::device_fence();
    delay(5, check).at("guard (reset high)")?;
    if io::read32(pad(GPIO89, 0)) & 0x3ff != CTL_QUP4_89
        || io::read32(pad(GPIO90, 0)) & 0x3ff != CTL_QUP4_90
        || io::read32(pad(GPIO69, 0)) & 0x3ff != CTL_RESET
        || io::read32(pad(GPIO69, 4)) & 2 == 0
    {
        return Err(Error::Busy).at("pad read-back");
    }
    // GENI FIFO controller: Linux's FIFO-mode selection, then the touch path's attach.
    let refused = Cell::new(None);
    let mut pio = Pio::new(check, &h.irq, &refused);
    crate::println!("speaker-amp: SE4 {}", se4_state(&pio));
    let selected = i2c::select_fifo_mode(&mut pio).map_err(geni);
    let inventory = match selected {
        Ok(inventory) => inventory,
        Err(e) => {
            crate::println!("speaker-amp: SE4 refused FIFO mode, refused access {:x?}", refused.get());
            return Err(e).at("SE4 FIFO mode (protocol 3, FIFO interface, idle)");
        }
    };
    if inventory.tx_depth != 16 || inventory.rx_depth != 16 {
        return Err(Error::NotSupported).at("SE4 FIFO depth 16");
    }
    let controller = match i2c::Controller::attach_powered(pio, I2C_SOURCE_HZ) {
        Ok(c) => c,
        Err(e) => {
            crate::println!("speaker-amp: SE4 attach refused, refused access {:x?}", refused.get());
            return Err(geni(e)).at("SE4 attach");
        }
    };
    let (_, state) = controller.into_parts();
    h.protocol = Some(state);
    let revision =
        with_bus(&mut h, check, |bus| max98927::prepare_tone(&mut Dyn(bus))).map_err(|f| f.kernel()).at("MAX98927 set-up")?;
    source_ok(&gcc).at("SE4 clock source after set-up")?;
    Ok(Prepared { revision })
}
fn held() -> Result<Arc<Mutex<Held>>, Error> {
    HELD.lock().clone().ok_or(Error::Busy)
}
/// QUAT MI2S RX pads to qua_mi2s (Linux quat_mi2s_active + quat_mi2s_sd1_active),
/// or back to the values found at boot.
pub(super) fn i2s_pads(active: bool, check: &dyn Fn() -> Result<(), Error>) -> Result<(), Error> {
    let held = held()?;
    let h = held.lock();
    check()?;
    for (i, base) in [GPIO58, GPIO59, GPIO61].into_iter().enumerate() {
        let (ctl, out) = match (active, i) {
            (true, 2) => (CTL_I2S_DATA, h.i2s[i][1]),
            (true, _) => (CTL_I2S_CLOCK, h.i2s[i][1] | 2),
            (false, _) => (h.i2s[i][0], h.i2s[i][1]),
        };
        io::write32(pad(base, 4), out & 2);
        io::write32(pad(base, 0), ctl);
        io::device_fence();
        if io::read32(pad(base, 0)) & 0x3ff != ctl & 0x3ff {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
/// Input-bit reads per pad. At the 0.1-1 us a TLMM read takes, 2048 reads
/// span 0.2-2 ms: hundreds of 1.536 MHz BCLK edges and at least ten 48 kHz
/// word-select edges.
const PAD_SAMPLES: usize = 2048;
/// GPIO58 (BCLK), 59 (WS) and 61 (SD1): CTL and IO, then the IO input bit
/// (bit 0, what Linux msm_gpio_get reads for any function) PAD_SAMPLES times
/// in a row. Read only. Also returns how long the sampling took.
pub(super) fn sample_pads(check: &dyn Fn() -> Result<(), Error>) -> Result<([speaker_diag::Pad; 3], u64), Error> {
    let _held = held()?;
    let started = crate::time::now_ns();
    let mut out = [speaker_diag::Pad::default(); 3];
    for (slot, base) in out.iter_mut().zip([GPIO58, GPIO59, GPIO61]) {
        check()?;
        let ctl = io::read32(pad(base, 0));
        let io_reg = pad(base, 4);
        let first = io::read32(io_reg);
        *slot = speaker_diag::Pad::sample(ctl, first, (0..PAD_SAMPLES).map(|_| io::read32(io_reg) & 1 == 1));
    }
    Ok((out, crate::time::now_ns().saturating_sub(started)))
}
/// The amplifier's DIAGNOSTIC registers (status, flags, clock monitor,
/// brownout, enables). Read only. A failed transfer is followed by the engine
/// recovery, so the amplifier-off that comes later starts on a usable bus.
pub(super) fn diagnostic(check: &dyn Fn() -> Result<(), Error>) -> Result<speaker_diag::Amp, Fault> {
    let none = |error| Fault { error, access: None, transfer: 0 };
    let held = held().map_err(|_| none(qcom_audio::Error::Busy))?;
    let mut h = held.lock();
    let result = with_bus(&mut h, check, |bus| max98927::diagnostic(&mut Dyn(bus))).map(speaker_diag::Amp);
    if result.as_ref().is_err_and(|f| matches!(f.error, qcom_audio::Error::Transport(_))) {
        let _ = recover(&mut h, check);
    }
    result
}
/// Amplifier power-up wait before the first read after GLOBAL_EN. R11 and
/// Linux never read the amplifier right after enabling it (cached regmap);
/// this waits before checking, and retries a NACKed check after recovery.
const POWER_UP_MS: u64 = 10;
const CHECK_ATTEMPTS: u32 = 3;
const RETRY_MS: u64 = 5;
#[derive(Clone, Copy, Debug)]
pub(super) struct On {
    /// Interrupt_Raw_1..3 before SPK_EN and after the check.
    pub before: [u8; 3],
    pub after: [u8; 3],
    /// Checks NACKed and recovered before one read back.
    pub retries: u32,
}
/// Interrupt_Raw_1..3 (clock start/stop, power-up done/fail), SPK_EN then
/// GLOBAL_EN as R11 (max98927::enable), the power-up wait, then both enables
/// and the gains read back, recovering the engine after a NACKed check.
pub(super) fn enable(process: &Arc<crate::process::Process>, check: &dyn Fn() -> Result<(), Error>) -> Result<On, Fault> {
    let none = |error| Fault { error, access: None, transfer: 0 };
    let held = held().map_err(|_| none(qcom_audio::Error::Busy))?;
    super::qcom_power::verify_adsp_speaker(process).map_err(|_| none(qcom_audio::Error::Poisoned))?;
    let mut h = held.lock();
    let before = with_bus(&mut h, check, |bus| max98927::raw_status(&mut Dyn(bus)))?;
    with_bus(&mut h, check, |bus| max98927::enable(&mut Dyn(bus)))?;
    delay(POWER_UP_MS, check).map_err(|_| none(qcom_audio::Error::Timeout))?;
    let mut retries = 0;
    loop {
        match with_bus(&mut h, check, |bus| {
            max98927::enabled(&mut Dyn(bus))?;
            max98927::raw_status(&mut Dyn(bus))
        }) {
            Ok(after) => return Ok(On { before, after, retries }),
            Err(fault) if matches!(fault.error, qcom_audio::Error::Transport(_)) && retries + 1 < CHECK_ATTEMPTS => {
                retries += 1;
                recover(&mut h, check).map_err(|_| fault)?;
                delay(RETRY_MS, check).map_err(|_| fault)?;
            }
            Err(fault) => return Err(fault),
        }
    }
}
/// How the amplifier was turned off.
#[derive(Clone, Copy, Debug)]
pub(super) enum Bus {
    /// GLOBAL_EN and SPK_EN cleared and read back as 0.
    Disabled,
    /// The controller never attached, so no amplifier register was ever
    /// written: the amplifier is as its reset left it (both enables 0).
    NeverWritten,
    /// The disable failed, the engine was recovered and the one retry worked.
    DisabledOnRetry(Fault),
    Failed(Fault),
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Off {
    pub bus: Bus,
    /// GPIO69 CTL/IO after driving it low; None if the pads were never claimed.
    pub reset: Option<(u32, u32)>,
}
impl Off {
    /// Safe: the enables are 0 (read back, or never written) and the reset
    /// pad reads back as an output driving low.
    pub fn safe(&self) -> bool {
        matches!(self.bus, Bus::Disabled | Bus::DisabledOnRetry(_) | Bus::NeverWritten)
            && self.reset.is_some_and(|(ctl, io)| ctl & (0x3c | 0x200) == 0x200 && io & 2 == 0)
    }
}
impl core::fmt::Display for Off {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.bus {
            Bus::Disabled => f.write_str("enables 0 read back")?,
            Bus::NeverWritten => f.write_str("bus never attached, amp never written")?,
            Bus::DisabledOnRetry(first) => write!(f, "enables 0 read back on the retry after recovery (first: {first})")?,
            Bus::Failed(e) => write!(f, "I2C disable failed after recovery and one retry: {e}")?,
        }
        match self.reset {
            Some((ctl, io)) if ctl & (0x3c | 0x200) == 0x200 && io & 2 == 0 => write!(f, ", reset GPIO69 low (ctl {ctl:x} io {io:x})"),
            Some((ctl, io)) => write!(f, ", reset GPIO69 NOT LOW (ctl {ctl:x} io {io:x})"),
            None => f.write_str(", pads never claimed"),
        }
    }
}
/// GLOBAL_EN then SPK_EN cleared and read back (if the bus ever attached),
/// then GPIO69 driven low as an output and read back, whatever the bus did.
pub(super) fn shutdown(process: &Arc<crate::process::Process>, check: &dyn Fn() -> Result<(), Error>) -> Off {
    let Ok(held) = held() else { return Off { bus: Bus::NeverWritten, reset: None } };
    // Turning the amplifier off is attempted even if the lease check fails:
    // it is the safe direction and the SE4 votes stay held until reset.
    if let Err(e) = super::qcom_power::verify_adsp_speaker(process) {
        crate::println!("speaker-amp: lease check {e:?} at shutdown");
    }
    let bus = {
        let mut h = held.lock();
        if h.protocol.is_none() {
            Bus::NeverWritten
        } else {
            match with_bus(&mut h, check, |bus| max98927::disable(&mut Dyn(bus))) {
                Ok(()) => Bus::Disabled,
                // Linux geni i2c: a NACK leaves the engine usable after the
                // command ends; recover it and retry the disable once.
                Err(first) => {
                    let _ = recover(&mut h, check);
                    let _ = delay(RETRY_MS, check);
                    match with_bus(&mut h, check, |bus| max98927::disable(&mut Dyn(bus))) {
                        Ok(()) => Bus::DisabledOnRetry(first),
                        Err(second) => Bus::Failed(second),
                    }
                }
            }
        }
    };
    // R11 never asserts reset after probe; the tone image does, so the
    // amplifier is in hardware shutdown until the reboot resets the pad.
    io::write32(pad(GPIO69, 4), 0);
    io::write32(pad(GPIO69, 0), CTL_RESET);
    io::device_fence();
    let reset = Some((io::read32(pad(GPIO69, 0)), io::read32(pad(GPIO69, 4))));
    Off { bus, reset }
}
