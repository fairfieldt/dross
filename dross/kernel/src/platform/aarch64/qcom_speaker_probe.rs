// SPDX-License-Identifier: GPL-2.0-only
//! UNREGISTERED fixed MAX98927L muted revision backend. No userspace MMIO,
//! rail/pad/reset/amp-value write, DMA, audio clock or playback operation.
//! Board integration must install kernel_mmio_owned with registration atomically,
//! then call acquire only under the sole qcom_power coordinator/lease/guard.
use super::qcom_power::OperationGuard;
use alloc::sync::Arc;
use core::cell::Cell;
use dross_abi::{Error, io};
use qcom_audio::speaker_power::{SpeakerPower, State};
use qcom_geni::{I2c, i2c};
use qcom_platform::{
    self as common, Registers,
    cmd_db::Database,
    geni::{Engine, PerformanceBank},
    rpmh::Rsc,
};
use spin::Mutex;
const SE: u64 = 0x890000;
const SOURCE: u32 = 637;
// Exact R11 pinctrl-sdm845-v2 only: GPIO89/90 SOUTH, GPIO69 EAST.
const PADS: [u64; 3] = [0x3d59000, 0x3d5a000, 0x3545000];
const SCOPES: [(u64, u64); 6] = [
    (0x100000, 0x1f0000),
    (SE, 0x4000),
    (0x8c0000, 0x6000),
    (PADS[0], 4096),
    (PADS[1], 4096),
    (PADS[2], 4096),
];
struct Resources(());
static RESOURCES: Mutex<Option<Resources>> = Mutex::new(None);
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == v.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(v)
                .all(|(a, b)| a == b.to_be_bytes())
    })
}
fn bytes(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == v)
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn id(tree: &fdt::Fdt<'_>, n: &fdt::node::FdtNode<'_, '_>) -> Result<u32, Error> {
    let id = n
        .property("phandle")
        .and_then(|p| p.as_usize())
        .filter(|v| *v != 0 && *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)? as u32;
    if tree
        .all_nodes()
        .filter(|n| cells(n, "phandle", &[id]))
        .count()
        != 1
    {
        return Err(Error::NotSupported);
    }
    Ok(id)
}
fn enabled(n: &fdt::node::FdtNode<'_, '_>) -> bool {
    matches!(
        n.property("status").and_then(|p| p.as_str()),
        None | Some("ok" | "okay")
    )
}
/// Actual handed FDT plus original allocator geometry, not static phandle/hash.
/// It admits no amplifier supply: matching R11 regulator path is compiled out
/// and exact child declares none. We retain board power and only observe muted
/// readable hardware; unknown/added supply metadata refuses instead of guessing.
fn admit(tree: &fdt::Fdt<'_>) -> Result<Resources, Error> {
    let get = |p| tree.find_node(p).ok_or(Error::NotSupported);
    let root = get("/")?;
    let gcc = get("/soc/qcom,gcc@100000")?;
    let se = get("/soc/i2c@890000")?;
    let wrap = get("/soc/qcom,qupv3_0_geni_se@8c0000")?;
    let tlmm = get("/soc/pinctrl@03400000")?;
    let active = get("/soc/pinctrl@03400000/qupv3_se4_i2c_pins/qupv3_se4_i2c_active")?;
    let gid = id(tree, &gcc)?;
    let wid = id(tree, &wrap)?;
    let tid = id(tree, &tlmm)?;
    let pid = id(tree, &active)?;
    let amp = se.children().next().ok_or(Error::NotSupported)?;
    if !compatible(&root, "qcom,sdm845")
        || !cells(&root, "qcom,msm-id", &[0x141, 0x20001])
        || !compatible(&gcc, "qcom,gcc-sdm845-v2.1")
        || !cells(&gcc, "reg", &[0x100000, 0x1f0000])
        || !compatible(&se, "qcom,i2c-geni")
        || !enabled(&se)
        || !cells(&se, "reg", &[SE as u32, 0x4000])
        || !cells(&se, "interrupts", &[0, 605, 0])
        || !bytes(&se, "clock-names", b"se-clk\0m-ahb\0s-ahb\0")
        || !cells(&se, "clocks", &[gid, 84, gid, 108, gid, 109])
        || !cells(&se, "qcom,wrapper-core", &[wid])
        || !compatible(&wrap, "qcom,qupv3-geni-se")
        || !cells(&wrap, "reg", &[0x8c0000, 0x6000])
        || !cells(&wrap, "qcom,bus-mas-id", &[86])
        || !cells(&wrap, "qcom,bus-slv-id", &[512])
        || !compatible(&tlmm, "qcom,sdm845-pinctrl-v2")
        || !cells(&tlmm, "reg", &[0x3400000, 0xc00000, 0x179900f0, 0x60])
        || !cells(&tlmm, "#gpio-cells", &[2])
        || tlmm.property("gpio-controller").is_none()
        || !cells(&se, "pinctrl-0", &[pid])
        || !bytes(&se, "pinctrl-names", b"default\0sleep\0")
        || se.children().count() != 1
        || amp.name != "max98927@3a"
        || !compatible(&amp, "maxim,max98927L")
        || !enabled(&amp)
        || !cells(&amp, "reg", &[0x3a])
        || !cells(&amp, "mono_stereo_mode", &[0])
        || !cells(&amp, "maxim,98927-reset-gpio", &[tid, 69, 0])
        || amp.properties().any(|p| {
            !matches!(
                p.name,
                "status"
                    | "maxim,98927-reset-gpio"
                    | "mono_stereo_mode"
                    | "reg"
                    | "compatible"
                    | "phandle"
                    | "linux,phandle"
            )
        })
    {
        return Err(Error::NotSupported);
    }
    let mux = active
        .children()
        .find(|n| n.name == "mux")
        .ok_or(Error::NotSupported)?;
    let cfg = active
        .children()
        .find(|n| n.name == "config")
        .ok_or(Error::NotSupported)?;
    if !bytes(&mux, "pins", b"gpio89\0gpio90\0")
        || !bytes(&mux, "function", b"qup4\0")
        || !bytes(&cfg, "pins", b"gpio89\0gpio90\0")
        || !cells(&cfg, "drive-strength", &[2])
        || cfg.property("bias-disable").is_none()
    {
        return Err(Error::NotSupported);
    }
    let mut seen = false;
    for n in tree
        .all_nodes()
        .filter(|n| bytes(n, "device_type", b"memory\0"))
    {
        seen = true;
        for r in n.reg().ok_or(Error::NotSupported)? {
            let s = r.starting_address as u64;
            let e = s
                .checked_add(r.size.ok_or(Error::NotSupported)? as u64)
                .ok_or(Error::OutOfRange)?;
            if SCOPES.iter().any(|&(p, n)| p < e && s < p + n) {
                return Err(Error::AccessDenied);
            }
        }
    }
    if !seen {
        return Err(Error::NotSupported);
    }
    for (p, n) in SCOPES {
        if crate::mem::overlaps_ram(p, n) || crate::mem::allocator_overlaps_releasable(p, n)? {
            return Err(Error::AccessDenied);
        }
    }
    Ok(Resources(()))
}
/// Caller must atomically install raw-derivation exclusions for these private
/// SE/GPIO/GCC extents with optional profile registration. Not yet called.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let r = admit(tree)?;
    let mut s = RESOURCES.lock();
    if s.is_some() {
        return Err(Error::Busy);
    }
    *s = Some(r);
    Ok(())
}
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if RESOURCES.lock().is_none() {
        return false;
    }
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    [
        (0x117000, 4096),
        (0x152000, 4096),
        (SE, 0x4000),
        (0x8c0000, 0x6000),
        (PADS[0], 4096),
        (PADS[1], 4096),
        (PADS[2], 4096),
    ]
    .iter()
    .any(|&(p, n)| base < p + n && end > p)
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Pending,
    Masked,
    Power,
    Preflight,
    Pio,
    Complete,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Identity {
    pub revision: u8,
    pub global: [u8; 2],
    pub amplifier: [u8; 2],
}
#[derive(Clone, Copy, Debug, Default)]
struct Last {
    offset: u32,
    value: u32,
    irq: u32,
    status: u32,
}
struct Pending {
    power: SpeakerPower,
    irq: Option<crate::irq::MaskedInterrupt>,
    stage: Stage,
    failed: bool,
    identity: Option<Identity>,
    protocol: Option<i2c::ControllerState>,
    pads: [[u32; 3]; 3],
    source: Option<Source>,
    trace: IdentityTrace,
}
static PENDING: Mutex<Option<Arc<Mutex<Pending>>>> = Mutex::new(None);
pub(super) struct SpeakerHeld(Arc<Mutex<Pending>>);
impl SpeakerHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        let p = self.0.lock();
        if p.failed
            || p.stage != Stage::Complete
            || p.identity.is_none()
            || p.power.state() != State::Held
            || p.protocol.as_ref().is_none_or(|s| s.poisoned())
        {
            return Err(Error::Busy);
        }
        p.irq.as_ref().ok_or(Error::AccessDenied)?.verify_disabled()
    }
}
fn check(g: &dyn OperationGuard) -> Result<(), Error> {
    g.verify_deadline(crate::time::now_ns(), g.deadline())
}
fn ce(e: common::Error) -> Error {
    match e {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        _ => Error::Busy,
    }
}
fn ge(e: qcom_geni::Error) -> Error {
    match e {
        qcom_geni::Error::Timeout => Error::TimedOut,
        qcom_geni::Error::Unsupported => Error::NotSupported,
        _ => Error::Busy,
    }
}
struct Guarded<'a, R> {
    io: &'a mut R,
    guard: &'a dyn OperationGuard,
}
impl<R: Registers> Registers for Guarded<'_, R> {
    fn read(&self, b: common::Block, o: u32) -> common::Result<u32> {
        check(self.guard).map_err(|_| common::Error::Poisoned)?;
        self.io.read(b, o)
    }
    fn write(&mut self, b: common::Block, o: u32, v: u32) -> common::Result<()> {
        check(self.guard).map_err(|_| common::Error::Poisoned)?;
        self.io.write(b, o, v)
    }
    fn now_us(&self) -> u64 {
        self.io.now_us()
    }
    fn pause(&mut self) {
        self.io.pause()
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Source {
    selector: u32,
    clock: u32,
    banks: [PerformanceBank; 2],
    root: common::geni::ClockObservation,
}
fn source(se: u64, gcc: &impl Registers, guard: &dyn OperationGuard) -> Result<Source, Error> {
    check(guard)?;
    let selector = io::read32(se + 0x7c);
    check(guard)?;
    let clock = io::read32(se + 0x48);
    let root = common::geni::observe_clock(gcc, Engine::Speaker4).map_err(ce)?;
    if !root.controller_running() {
        return Err(Error::Busy);
    }
    let mut banks = [PerformanceBank {
        configuration: 0,
        m: 0,
        n: 0,
    }; 2];
    if root.dfs & 1 == 0 {
        banks.fill(PerformanceBank {
            configuration: root.configuration,
            m: root.m,
            n: root.n,
        });
        return Ok(Source {
            selector,
            clock,
            banks,
            root,
        });
    }
    for (i, b) in [0, selector].into_iter().enumerate() {
        if i == 1 && b == 0 {
            banks[1] = banks[0];
            break;
        }
        let o = common::geni::performance_offsets(b).map_err(ce)?;
        banks[i] = PerformanceBank {
            configuration: gcc
                .read(common::Block::Gcc, Engine::Speaker4.root() + o[0])
                .map_err(ce)?,
            m: gcc
                .read(common::Block::Gcc, Engine::Speaker4.root() + o[1])
                .map_err(ce)?,
            n: gcc
                .read(common::Block::Gcc, Engine::Speaker4.root() + o[2])
                .map_err(ce)?,
        };
    }
    Ok(Source {
        selector,
        clock,
        banks,
        root,
    })
}
fn pads_ready(p: &[[u32; 3]; 3]) -> Result<(), Error> {
    // Exactly2mA/no-bias qup4 function2 for89, function3 for90, OE0.
    // Reset69 must already be GPIO output high. No reset/pad changes in probe.
    if p[0][0] & 0x3ff != 8
        || p[1][0] & 0x3ff != 12
        || p[2][0] & (0x3c | 0x200) != 0x200
        || p[2][1] & 2 == 0
        || p.iter().any(|r| r[2] & 0x101 != 0)
    {
        return Err(Error::Busy);
    }
    Ok(())
}
fn pio_read(o: u32) -> bool {
    [
        0x28, 0x40, 0x48, 0x64, 0x68, 0x7c, 0x258, 0x610, 0x780, 0x800, 0x804, 0xe18, 0xe24, 0xe28,
        0xe30,
    ]
    .contains(&o)
}
fn pio_write(o: u32, v: u32, tx: u32, rx: u32, cgc: Option<u32>, dma: Option<u32>) -> bool {
    match o {
        0x28 => cgc.is_some_and(|old| v == old | 0x7f),
        0xe30 => dma.is_some_and(|old| v == old | 0xf),
        0x20 => v == 1,
        0x24 => v == 0x7f,
        0x254 => v == 0,
        0x260 | 0x284 => v == 0xfe | 0x1fe << 10,
        0x264 | 0x288 => v == 0x2fe | 0x3ff << 10,
        0x7c => v == 0,
        0x48 => v == 0x21,
        0x278 => v == 5 << 20 | 12 << 10 | 24,
        0x26c => v == 2,
        0x270 => v == 1,
        0x80c => v <= 1,
        0x810 => v == 1,
        0x814 => v == 16,
        0x614 => v == 0x7f00342f,
        0x618 => true,
        0xe1c => v == 4,
        0x604 => v == 2,
        0x600 => v == 0x08007404 && tx == 2 || v == 0x10007400 && rx == 1,
        // Two BE address bytes packed into the LE FIFO; never a value payload.
        0x700 => tx == 2 && [0xff00, 0x3a00, 0xff01].contains(&v),
        _ => false,
    }
}
struct Pio<'a> {
    se: u64,
    guard: &'a dyn OperationGuard,
    irq: &'a crate::irq::MaskedInterrupt,
    last: &'a Cell<Last>,
    tx: Cell<u32>,
    rx: Cell<u32>,
    cgc: Cell<Option<u32>>,
    dma: Cell<Option<u32>>,
}
impl Pio<'_> {
    fn check(&self) -> qcom_geni::Result<()> {
        check(self.guard)
            .and_then(|()| self.irq.verify_disabled())
            .map_err(|_| qcom_geni::Error::Timeout)
    }
}
impl qcom_geni::Registers for Pio<'_> {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        if !pio_read(o) {
            return Err(qcom_geni::Error::Mapping);
        }
        self.check()?;
        io::device_fence();
        let v = io::read32(self.se + u64::from(o));
        io::device_fence();
        if o == 0x28 {
            self.cgc.set(Some(v))
        }
        if o == 0xe30 {
            self.dma.set(Some(v))
        }
        let mut l = self.last.get();
        l.offset = o;
        l.value = v;
        if o == 0x610 {
            l.irq = v
        }
        if o == 0x40 {
            l.status = v
        }
        self.last.set(l);
        Ok(v)
    }
    fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
        if !pio_write(
            o,
            v,
            self.tx.get(),
            self.rx.get(),
            self.cgc.get(),
            self.dma.get(),
        ) {
            return Err(qcom_geni::Error::Mapping);
        }
        self.check()?;
        if o == 0x26c {
            self.tx.set(v)
        }
        if o == 0x270 {
            self.rx.set(v)
        }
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
/// Fixed register reads only. GLOBAL and AMP must both remain disabled. Never
/// whitelist a guessed revision: matching R11 accepts any readable REV_ID.
#[derive(Clone, Copy, Debug, Default)]
struct IdentityTrace {
    register: u16,
    completed: u8,
    values: [u8; 5],
}
fn read_identity(bus: &mut impl I2c, trace: &mut IdentityTrace) -> qcom_geni::Result<Identity> {
    let mut read = |r: u16| {
        trace.register = r;
        let mut v = [0];
        bus.write_read(0x3a, &r.to_be_bytes(), &mut v)?;
        trace.values[usize::from(trace.completed)] = v[0];
        trace.completed += 1;
        Ok(v[0])
    };
    let global0 = read(0xff)?;
    let amp0 = read(0x3a)?;
    if (global0 | amp0) & 1 != 0 {
        return Err(qcom_geni::Error::Busy);
    }
    let revision = read(0x1ff)?;
    let global1 = read(0xff)?;
    let amp1 = read(0x3a)?;
    if (global1 | amp1) & 1 != 0 {
        return Err(qcom_geni::Error::Busy);
    }
    Ok(Identity {
        revision,
        global: [global0, global1],
        amplifier: [amp0, amp1],
    })
}
/// ONLY the sole qcom_power coordinator may invoke this under its current
/// process/epoch, exclusive fixed profile and one actual finite guard. The
/// caller retains its real lease; this pending graph retains all effects.
/// Combined playback must borrow its existing ADSP lifecycle guard, not renew.
pub(super) fn acquire(
    io: &mut impl Registers,
    rsc: &mut Rsc,
    db: &Database<'_>,
    guard: &dyn OperationGuard,
) -> Result<SpeakerHeld, Error> {
    if RESOURCES.lock().is_none() {
        return Err(Error::NotSupported);
    }
    check(guard)?;
    let power = SpeakerPower::prepare(db).map_err(ce)?;
    let pending = Arc::new(Mutex::new(Pending {
        power,
        irq: None,
        stage: Stage::Pending,
        failed: true,
        identity: None,
        protocol: None,
        pads: [[0; 3]; 3],
        source: None,
        trace: IdentityTrace::default(),
    }));
    {
        let mut s = PENDING.lock();
        if s.is_some() {
            return Err(Error::Busy);
        }
        *s = Some(pending.clone());
    }
    let mut p = pending.lock();
    let last = Cell::new(Last::default());
    let mut gcc = Guarded { io, guard };
    let result = (|| {
        p.irq = Some(crate::irq::MaskedInterrupt::claim(SOURCE, || check(guard))?);
        p.stage = Stage::Masked;
        p.stage = Stage::Power;
        p.power.hold(&mut gcc, rsc).map_err(ce)?;
        p.stage = Stage::Preflight;
        check(guard)?;
        let se = crate::mem::map_mmio(SE, 0x4000);
        let before = source(se, &gcc, guard)?;
        p.source = Some(before);
        if before.selector != 0 || !before.banks[0].cxo_19m2() {
            return Err(Error::NotSupported);
        }
        for (i, base) in PADS.into_iter().enumerate() {
            check(guard)?;
            let page = crate::mem::map_mmio(base, 4096);
            for (j, o) in [0, 4, 8].into_iter().enumerate() {
                check(guard)?;
                p.pads[i][j] = io::read32(page + o);
            }
        }
        pads_ready(&p.pads)?;
        if source(se, &gcc, guard)? != before {
            return Err(Error::Busy);
        }
        p.stage = Stage::Pio;
        let Pending {
            irq,
            protocol,
            trace,
            ..
        } = &mut *p;
        let irq = irq.as_ref().ok_or(Error::AccessDenied)?;
        let pio = Pio {
            se,
            guard,
            irq,
            last: &last,
            tx: Cell::new(0),
            rx: Cell::new(0),
            cgc: Cell::new(None),
            dma: Cell::new(None),
        };
        let state = i2c::inventory(&pio).map_err(ge)?;
        if state.tx_depth != 16 || state.rx_depth != 16 {
            return Err(Error::NotSupported);
        }
        let controller = i2c::Controller::attach_powered(pio, 19_200_000).map_err(ge)?;
        let (pio, state) = controller.into_parts();
        *protocol = Some(state);
        let mut bus = protocol.as_mut().ok_or(Error::AccessDenied)?.with_io(pio);
        let identity = read_identity(&mut bus, trace).map_err(ge)?;
        drop(bus);
        check(guard)?;
        let after = source(se, &gcc, guard)?;
        if after.selector != 0
            || after.banks != before.banks
            || after.root != before.root
            || after.clock != 0x21
        {
            return Err(Error::Busy);
        }
        // Pad/routing state must also stay unchanged throughout the transaction.
        for (i, base) in PADS.into_iter().enumerate() {
            check(guard)?;
            let page = crate::mem::map_mmio(base, 4096);
            for (j, o) in [0, 4, 8].into_iter().enumerate() {
                check(guard)?;
                if io::read32(page + o) != p.pads[i][j] {
                    return Err(Error::Busy);
                }
            }
        }
        p.identity = Some(identity);
        p.stage = Stage::Complete;
        p.failed = false;
        Ok(identity)
    })();
    match result {
        Ok(id) => {
            crate::println!(
                "speaker-ro: rev={:02x} GLOBAL={:02x?} AMP={:02x?}; muted",
                id.revision,
                id.global,
                id.amplifier
            );
            drop(p);
            Ok(SpeakerHeld(pending))
        }
        Err(e) => {
            p.failed = true;
            let l = last.get();
            crate::println!(
                "speaker-ro: source={:?} pads={:08x?} amp={:?}",
                p.source,
                p.pads,
                p.trace
            );
            crate::println!(
                "speaker-ro: {:?} {e:?} last={:03x}/{:08x} IRQ={:08x} STATUS={:08x}; retained",
                p.stage,
                l.offset,
                l.value,
                l.irq,
                l.status
            );
            Err(e)
        }
    }
}
#[cfg(test)]
#[path = "qcom_speaker_probe_tests.rs"]
mod tests;
