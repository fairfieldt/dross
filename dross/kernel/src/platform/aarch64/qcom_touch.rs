// SPDX-License-Identifier: GPL-2.0-only
//! Fixed cold Synaptics identity and guarded read-only F12 descriptor discovery.
//! No user MMIO/I2C/DMA operands.
//! Pending ownership is pinned before GIC/pad/analog/reset/PIO mutation.
use super::{qcom_geni_power as platform, qcom_power::OperationGuard};
use alloc::sync::Arc;
use core::cell::Cell;
use dross_abi::{Error, io};
use qcom_geni::{
    I2c,
    i2c::{self, Controller},
};
use qcom_platform::{self as common, Registers, cmd_db::Database, rpmh::Rsc};
use spin::Mutex;
const SOURCE: u32 = 389;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Pending,
    Masked,
    Preflight,
    BusPins,
    ResetLow,
    Analog,
    Vio,
    ResetPulse,
    ActivePins,
    Pio,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub descriptors: [[u8; 6]; 4],
    pub count: usize,
    pub status: u8,
    pub product: [u8; 8],
}
struct Pending {
    controller: platform::ControllerHeld,
    irq: Option<crate::irq::MaskedInterrupt>,
    stage: Stage,
    initial: [[u32; 3]; 5],
    observed: u16,
    identity: Option<Identity>,
    failed: bool,
    protocol: Option<i2c::ControllerState>,
    discovery: Option<qcom_geni::rmi4::discovery::Discovery>,
    reporting: Option<qcom_geni::rmi4::reporting::Reporting>,
}
static PENDING: Mutex<Option<Arc<Mutex<Pending>>>> = Mutex::new(None);
pub(super) struct SensorHeld(Arc<Mutex<Pending>>);
impl SensorHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        let mut p = self.0.lock();
        if p.failed || p.stage != Stage::Complete || p.identity.is_none() || p.protocol.as_ref().is_none_or(|s| s.poisoned()) {
            return Err(Error::Busy);
        }
        let result = p
            .controller
            .verify_analog()
            .and_then(|()| p.irq.as_ref().ok_or(Error::AccessDenied)?.verify_disabled());
        if result.is_err() {
            p.failed = true;
        }
        result
    }
}
fn check(guard: &dyn OperationGuard) -> Result<(), Error> {
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())
}
/// Sole coordinator's platform register adapter, checked before each RSC/GCC IO.
struct PlatformIo<'a, R> {
    inner: &'a mut R,
    guard: &'a dyn OperationGuard,
    error: Cell<Option<Error>>,
}
impl<R: Registers> Registers for PlatformIo<'_, R> {
    fn read(&self, b: common::Block, o: u32) -> common::Result<u32> {
        check(self.guard).map_err(|e| {
            self.error.set(Some(e));
            common::Error::Poisoned
        })?;
        self.inner.read(b, o)
    }
    fn write(&mut self, b: common::Block, o: u32, v: u32) -> common::Result<()> {
        check(self.guard).map_err(|e| {
            self.error.set(Some(e));
            common::Error::Poisoned
        })?;
        self.inner.write(b, o, v)
    }
    fn now_us(&self) -> u64 {
        self.inner.now_us()
    }
    fn pause(&mut self) {
        self.inner.pause()
    }
}
fn platform_error(e: common::Error) -> Error {
    match e {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        _ => Error::Busy,
    }
}
fn protocol_error(e: qcom_geni::Error) -> Error {
    match e {
        qcom_geni::Error::Timeout => Error::TimedOut,
        qcom_geni::Error::Unsupported => Error::NotSupported,
        _ => Error::Busy,
    }
}
/// Private engine boundary, implemented only by the actual fixed native owner
/// and recording host tests. It never escapes as a caller-powered capability.
trait ColdIo {
    fn stage(&mut self, stage: Stage);
    fn controller_idle(&mut self) -> Result<(), Error>;
    fn source(&mut self) -> Result<platform::Telemetry, Error>;
    fn read_pad(&mut self, pin: usize, offset: u32) -> Result<u32, Error>;
    fn write_pad(&mut self, pin: usize, offset: u32, value: u32) -> Result<(), Error>;
    fn delay_us(&mut self, us: u64) -> Result<(), Error>;
    fn analog(&mut self) -> Result<(), Error>;
    fn probe(&mut self) -> Result<Identity, Error>;
}
fn ctl(h: &mut impl ColdIo, p: usize, mask: u32, value: u32) -> Result<(), Error> {
    let old = h.read_pad(p, 0)?;
    let expected = (old & !mask) | (value & mask);
    h.write_pad(p, 0, expected)?;
    if h.read_pad(p, 0)? != expected {
        return Err(Error::Busy);
    }
    Ok(())
}
fn output(h: &mut impl ColdIo, p: usize, high: bool) -> Result<(), Error> {
    // Actual R11 msm_gpio_direction_output: output latch BEFORE output enable.
    let old = h.read_pad(p, 4)?;
    let expected = (old & !2) | if high { 2 } else { 0 };
    h.write_pad(p, 4, expected)?;
    if h.read_pad(p, 4)? & 2 != expected & 2 {
        return Err(Error::Busy);
    }
    ctl(h, p, 1 << 9, 1 << 9)
}
fn initialize(h: &mut impl ColdIo) -> Result<([[u32; 3]; 5], Identity), Error> {
    h.stage(Stage::Preflight);
    h.controller_idle()?;
    let before = h.source()?;
    if before.selector != 0 || !before.banks[0].cxo_19m2() {
        return Err(Error::NotSupported);
    }
    let mut initial = [[0; 3]; 5];
    for (p, row) in initial.iter_mut().enumerate() {
        for (i, o) in [0, 4, 8].into_iter().enumerate() {
            row[i] = h.read_pad(p, o)?;
        }
    }
    // R11 PINGROUP intr_enable_bit0 and dir_conn_en_bit8. GPIO IRQ status and
    // selector tables are untouched; no shared TLMM parent240 claim is needed.
    if initial.iter().any(|r| r[2] & 0x101 != 0)
        || initial[..2].iter().any(|r| r[0] & (1 << 9) != 0)
        || initial[2..].iter().any(|r| r[0] & 0x3c != 0)
        || h.source()? != before
    {
        return Err(Error::Busy);
    }
    h.stage(Stage::BusPins);
    for p in [0, 1] {
        ctl(h, p, 0x1ff, 4)?;
    } // muxqup12=1,2mA,biasdisabled; preserve OE0
    h.stage(Stage::ResetLow);
    output(h, 3, false)?;
    h.stage(Stage::Analog);
    h.analog()?;
    h.delay_us(10_000)?;
    h.stage(Stage::Vio);
    output(h, 2, true)?;
    h.delay_us(10_000)?;
    h.stage(Stage::ResetPulse);
    output(h, 3, true)?;
    h.delay_us(10_000)?;
    output(h, 3, false)?;
    h.delay_us(10_000)?;
    output(h, 3, true)?;
    h.stage(Stage::ActivePins);
    ctl(h, 3, 0x1ff, 0x1c3)?;
    ctl(h, 4, 0x3ff, 0x1c3)?; //16mA,pullup; resetout/attentionin
    h.delay_us(100_000)?;
    if h.source()? != before {
        return Err(Error::Busy);
    }
    for p in [0, 1] {
        if h.read_pad(p, 0)? & 0x3ff != 4 {
            return Err(Error::Busy);
        }
    }
    for p in [2, 3] {
        if h.read_pad(p, 0)? & (0x3c | 0x200) != 0x200 || h.read_pad(p, 4)? & 2 == 0 {
            return Err(Error::Busy);
        }
    }
    if h.read_pad(4, 0)? & 0x3ff != 0x1c3 {
        return Err(Error::Busy);
    }
    h.stage(Stage::Pio);
    let identity = h.probe()?;
    let after = h.source()?;
    if after.banks != before.banks || after.selector != 0 || after.serial_clock != 0x21 {
        return Err(Error::Busy);
    }
    h.stage(Stage::Complete);
    Ok((initial, identity))
}
/// Only page-select and read-pointer writes are emitted. No F01 command/control
/// or firmware/calibration action. R11 product identity is QueryBase+11,8bytes.
fn read_identity(bus: &mut impl I2c) -> qcom_geni::Result<Identity> {
    bus.write(0x20, &[0xff, 0])?;
    let mut result = Identity {
        descriptors: [[0; 6]; 4],
        count: 0,
        status: 0,
        product: [0; 8],
    };
    let mut f01 = None;
    for (i, offset) in [0xe9, 0xe3, 0xdd, 0xd7].into_iter().enumerate() {
        bus.write_read(0x20, &[offset], &mut result.descriptors[i])?;
        let d = result.descriptors[i];
        result.count = i + 1;
        if d[5] == 0 || d[5] == 0xff {
            break;
        }
        if d[5] == 1 && f01.replace(d).is_some() {
            return Err(qcom_geni::Error::Malformed);
        }
    }
    let d = f01.ok_or(qcom_geni::Error::Unsupported)?;
    let start = d[0]
        .checked_add(11)
        .filter(|&p| p <= 247)
        .ok_or(qcom_geni::Error::Malformed)?;
    if d[3] == 0xff {
        return Err(qcom_geni::Error::Malformed);
    }
    let mut status = [0];
    bus.write_read(0x20, &[d[3]], &mut status)?;
    result.status = status[0];
    if result.status & 0x40 != 0 || result.status & 15 > 1 {
        return Err(qcom_geni::Error::DeviceReset);
    }
    bus.write_read(0x20, &[start], &mut result.product)?;
    if result.product.iter().all(|&b| b == 0) || result.product.iter().all(|&b| b == 0xff) {
        return Err(qcom_geni::Error::Malformed);
    }
    Ok(result)
}
#[derive(Clone, Copy, Default)]
struct LastPio {
    offset: u32,
    value: u32,
    irq: u32,
    status: u32,
}
fn pio_read_allowed(o: u32) -> bool {
    [
        0x28, 0x40, 0x48, 0x64, 0x68, 0x7c, 0x258, 0x610, 0x780, 0x800, 0x804, 0xe18, 0xe24, 0xe28,
        0xe30,
    ]
    .contains(&o)
}
fn pio_write_allowed(o: u32, v: u32, tx: u32, rx: u32, cgc: Option<u32>, dma: Option<u32>) -> bool {
    match o {
        0x28 => cgc.is_some_and(|old| v == old | 0x7f),
        0xe30 => dma.is_some_and(|old| v == old | 0xf),
        0x20 => v == 1,
        0x24 => v == 0x7f,
        0x254 => v == 0,
        0x260 | 0x284 => v == (0xfe | 0x1fe << 10),
        0x264 | 0x288 => v == (0x2fe | 0x3ff << 10),
        0x7c => v == 0,
        0x48 => v == 0x21,
        0x278 => v == (5 << 20 | 12 << 10 | 24),
        0x26c => v == 1 || v == 2,
        0x270 => matches!(v, 1 | 6 | 8),
        0x80c => v <= 1,
        0x810 => v == 1,
        0x814 => v == 16,
        0x614 => v == 0x7f00342f,
        0x618 => true,
        0xe1c => v == 4,
        0x604 => v == 2,
        0x600 => {
            v == 0x08004000 && tx == 2
                || v == 0x08004004 && tx == 1
                || v == 0x10004000 && matches!(rx, 1 | 6 | 8)
        }
        0x700 => {
            if tx == 2 {
                v == 0xff
            } else {
                tx == 1 && v < 0xff
            }
        }
        _ => false,
    }
}
fn pad_write_allowed(stage: Stage, p: usize, o: u32) -> bool {
    match stage {
        Stage::BusPins => matches!(p, 0 | 1) && o == 0,
        Stage::ResetLow | Stage::ResetPulse => p == 3 && matches!(o, 0 | 4),
        Stage::Vio => p == 2 && matches!(o, 0 | 4),
        Stage::ActivePins => matches!(p, 3 | 4) && o == 0,
        _ => false,
    }
}
#[derive(Clone,Copy)]
enum PioPolicy{Cold,Discover,Configure,Poll}
struct Pio<'a> {
    base: u64,
    guard: &'a dyn OperationGuard,
    irq: &'a crate::irq::MaskedInterrupt,
    last: &'a Cell<LastPio>,
    error: &'a Cell<Option<Error>>,
    tx: Cell<u32>,
    rx: Cell<u32>,
    cgc: Cell<Option<u32>>,
    dma: Cell<Option<u32>>,
    policy: PioPolicy,
}
impl Pio<'_> {
    fn check(&self) -> qcom_geni::Result<()> {
        check(self.guard)
            .and_then(|()| self.irq.verify_disabled())
            .map_err(|e| {
                self.error.set(Some(e));
                qcom_geni::Error::Timeout
            })
    }
}
impl qcom_geni::Registers for Pio<'_> {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        if !pio_read_allowed(o) {
            return Err(qcom_geni::Error::Mapping);
        }
        self.check()?;
        io::device_fence();
        let v = io::read32(self.base + u64::from(o));
        io::device_fence();
        if o == 0x28 {
            self.cgc.set(Some(v));
        }
        if o == 0xe30 {
            self.dma.set(Some(v));
        }
        let mut last = self.last.get();
        last.offset = o;
        last.value = v;
        if o == 0x610 {
            last.irq = v
        }
        if o == 0x40 {
            last.status = v
        }
        self.last.set(last);
        Ok(v)
    }
    fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
        let admitted=match self.policy {
            PioPolicy::Cold=>pio_write_allowed(o,v,self.tx.get(),self.rx.get(),self.cgc.get(),self.dma.get()),
            PioPolicy::Discover=>discovery_write_allowed(o,v,self.tx.get(),self.rx.get()),
            PioPolicy::Configure=>reporting_write_allowed(o,v,self.tx.get(),self.rx.get(),true),
            PioPolicy::Poll=>reporting_write_allowed(o,v,self.tx.get(),self.rx.get(),false),
        };
        if !admitted {
            return Err(qcom_geni::Error::Mapping);
        }
        self.check()?;
        if o == 0x26c {
            self.tx.set(v)
        }
        if o == 0x270 {
            self.rx.set(v)
        }
        io::write32(self.base + u64::from(o), v);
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
struct Native<'a, 'g, R> {
    controller: &'a mut platform::ControllerHeld,
    irq: &'a crate::irq::MaskedInterrupt,
    stage: &'a mut Stage,
    initial: &'a mut [[u32; 3]; 5],
    observed: &'a mut u16,
    io: &'a mut PlatformIo<'g, R>,
    rsc: &'a mut Rsc,
    pages: [u64; 5],
    se: u64,
    protocol: &'a mut Option<i2c::ControllerState>,
}
impl<R: Registers> Native<'_, '_, R> {
    fn check(&self) -> Result<(), Error> {
        check(self.io.guard)?;
        self.irq.verify_disabled()
    }
}
impl<R: Registers> ColdIo for Native<'_, '_, R> {
    fn stage(&mut self, s: Stage) {
        *self.stage = s;
    }
    fn controller_idle(&mut self) -> Result<(), Error> {
        self.check()?;
        let last = Cell::new(LastPio::default());
        let error = Cell::new(None);
        let pio = Pio {
            base: self.se,
            guard: self.io.guard,
            irq: self.irq,
            last: &last,
            error: &error,
            tx: Cell::new(0),
            rx: Cell::new(0),
            cgc: Cell::new(None),
            dma: Cell::new(None),
            policy: PioPolicy::Cold,
        };
        let s = i2c::inventory(&pio).map_err(protocol_error)?;
        use qcom_geni::Registers as _;
        if s.protocol != 3
            || s.primary_active
            || s.secondary_active
            || s.fifo_disabled
            || s.dma_mode
            || s.gsi_events != 0
            || s.tx_depth != 16
            || s.rx_depth != 16
            || pio.read32(0x800).map_err(protocol_error)? & 0x0fff_ffff != 0
            || pio.read32(0x804).map_err(protocol_error)? & 0x01ff_ffff != 0
        {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn source(&mut self) -> Result<platform::Telemetry, Error> {
        self.check()?;
        let first = common::geni::observe_clock(self.io, common::geni::Engine::Touch12)
            .map_err(platform_error)?;
        let t = platform::read_telemetry(
            |o| io::read32(self.se + u64::from(o)),
            |o| self.io.read(common::Block::Gcc, o).map_err(platform_error),
        )?;
        let last = common::geni::observe_clock(self.io, common::geni::Engine::Touch12)
            .map_err(platform_error)?;
        common::geni::stable_controller(&first, &last).map_err(platform_error)?;
        self.check()?;
        Ok(t)
    }
    fn read_pad(&mut self, p: usize, o: u32) -> Result<u32, Error> {
        if p >= 5 || ![0, 4, 8].contains(&o) || o == 8 && *self.stage != Stage::Preflight {
            return Err(Error::AccessDenied);
        }
        self.check()?;
        io::device_fence();
        let v = io::read32(self.pages[p] + u64::from(o));
        io::device_fence();
        if *self.stage == Stage::Preflight {
            self.initial[p][o as usize / 4] = v;
            *self.observed |= 1 << (p * 3 + o as usize / 4);
        }
        Ok(v)
    }
    fn write_pad(&mut self, p: usize, o: u32, v: u32) -> Result<(), Error> {
        if !pad_write_allowed(*self.stage, p, o) {
            return Err(Error::AccessDenied);
        }
        self.check()?;
        io::write32(self.pages[p] + u64::from(o), v);
        io::device_fence();
        Ok(())
    }
    fn delay_us(&mut self, us: u64) -> Result<(), Error> {
        if ![10_000, 100_000].contains(&us) {
            return Err(Error::InvalidArgs);
        }
        let end = crate::time::now_ns()
            .checked_add(us * 1000)
            .ok_or(Error::OutOfRange)?;
        loop {
            self.check()?;
            if crate::time::now_ns() >= end {
                return Ok(());
            }
            core::hint::spin_loop()
        }
    }
    fn analog(&mut self) -> Result<(), Error> {
        if *self.stage != Stage::Analog {
            return Err(Error::AccessDenied);
        }
        self.check()?;
        self.controller
            .hold_analog(self.io, self.rsc)
            .map_err(|e| self.io.error.get().unwrap_or(e))
    }
    fn probe(&mut self) -> Result<Identity, Error> {
        if *self.stage != Stage::Pio {
            return Err(Error::AccessDenied);
        }
        self.check()?;
        let last = Cell::new(LastPio::default());
        let error = Cell::new(None);
        let pio = Pio {
            base: self.se,
            guard: self.io.guard,
            irq: self.irq,
            last: &last,
            error: &error,
            tx: Cell::new(0),
            rx: Cell::new(0),
            cgc: Cell::new(None),
            dma: Cell::new(None),
            policy: PioPolicy::Cold,
        };
        let state = i2c::inventory(&pio).map_err(protocol_error)?;
        if state.tx_depth != 16 || state.rx_depth != 16 {
            return Err(Error::NotSupported);
        }
        let result = (|| {
            let mut controller =
                Controller::attach_powered(pio, 19_200_000).map_err(protocol_error)?;
            let result = read_identity(&mut controller).map_err(protocol_error);
            let (pio, protocol) = controller.into_parts();
            *self.protocol = Some(protocol);
            if result.is_ok() {
                use qcom_geni::Registers as _;
                if pio.read32(0x40).map_err(protocol_error)? & (1 | 1 << 12) != 0
                    || pio.read32(0x800).map_err(protocol_error)? & 0x0fff_ffff != 0
                    || pio.read32(0x804).map_err(protocol_error)? & 0x01ff_ffff != 0
                {
                    return Err(Error::Busy);
                }
            }
            result
        })();
        if let Err(e) = result {
            let v = last.get();
            crate::println!(
                "qcom-touch-cold: PIO {e:?} last={:03x}/{:08x} IRQ={:08x} STATUS={:08x}",
                v.offset,
                v.value,
                v.irq,
                v.status
            );
        }
        self.check()?;
        result.map_err(|e| error.get().unwrap_or(e))
    }
}
pub(super) fn acquire<R: Registers>(
    io: &mut R,
    rsc: &mut Rsc,
    db: &Database<'_>,
    guard: &dyn OperationGuard,
) -> Result<SensorHeld, Error> {
    check(guard)?;
    if !platform::cold_admitted() {
        return Err(Error::NotSupported);
    }
    if PENDING.lock().is_some() {
        return Err(Error::Busy);
    }
    let mut io = PlatformIo {
        inner: io,
        guard,
        error: Cell::new(None),
    };
    let controller =
        platform::acquire(&mut io, rsc, db).map_err(|e| io.error.get().unwrap_or(e))?;
    controller.cold_metadata()?;
    let pending = Arc::new(Mutex::new(Pending {
        controller,
        irq: None,
        stage: Stage::Pending,
        initial: [[0; 3]; 5],
        observed: 0,
        identity: None,
        failed: false,
        protocol: None,
        discovery: None,
        reporting: None,
    }));
    {
        let mut slot = PENDING.lock();
        if slot.is_some() {
            return Err(Error::Busy);
        }
        *slot = Some(pending.clone());
    }
    let result = (|| {
        let mut p = pending.lock();
        p.irq = Some(crate::irq::MaskedInterrupt::claim(SOURCE, || check(guard))?);
        p.stage = Stage::Masked;
        let pages = platform::GPIO_PAGES.map(|base| crate::mem::map_mmio(base, 4096));
        let se = crate::mem::map_mmio(0xa90000, 0x4000);
        let Pending {
            controller,
            irq,
            stage,
            initial,
            observed,
            protocol,
            ..
        } = &mut *p;
        let mut native = Native {
            controller,
            irq: irq.as_ref().unwrap(),
            stage,
            initial,
            observed,
            io: &mut io,
            rsc,
            pages,
            se,
            protocol,
        };
        let (initial, identity) = initialize(&mut native)?;
        p.initial = initial;
        p.identity = Some(identity);
        crate::println!(
            "qcom-touch-cold: PDTcount={} status={:02x} product={:02x?}",
            identity.count,
            identity.status,
            identity.product
        );
        for d in &identity.descriptors[..identity.count] {
            crate::println!("qcom-touch-cold: PDT {:02x?}", d);
        }
        for (pin, raw) in [49, 50, 88, 99, 125].into_iter().zip(initial) {
            crate::println!("qcom-touch-cold: GPIO{pin} initialIRQ={:08x}", raw[2]);
        }
        Ok(())
    })();
    if let Err(e) = result {
        let e = io.error.get().unwrap_or(e);
        let mut p = pending.lock();
        p.failed = true;
        crate::println!(
            "qcom-touch-cold: stage={:?} seen={:04x} refused {e:?}; retained until reset",
            p.stage,
            p.observed
        );
        for (i, pin) in [49, 50, 88, 99, 125].into_iter().enumerate() {
            if p.observed & (1 << (i * 3 + 2)) != 0 {
                crate::println!(
                    "qcom-touch-cold: GPIO{pin} initialIRQ={:08x}",
                    p.initial[i][2]
                );
            }
        }
        return Err(e);
    }
    let held = SensorHeld(pending);
    held.verify_held()?;
    Ok(held)
}

/// Runtime discovery cannot replay setup or alter packing/clocks/pads. The
/// only wire writes are page0 select and a one-byte kernel-derived read pointer.
fn discovery_write_allowed(o: u32, v: u32, tx: u32, rx: u32) -> bool {
    match o {
        0x26c => matches!(v, 1 | 2),
        0x270 => (1..=512).contains(&v),
        0x80c => v <= 1,
        0x618 => true,
        0x604 => v == 2,
        0x600 => v == 0x08004000 && tx == 2
            || v == 0x08004004 && tx == 1
            || v == 0x10004000 && (1..=512).contains(&rx),
        0x700 => tx == 2 && v == 0xff || tx == 1 && v < 0xff,
        _ => false,
    }
}
impl SensorHeld {
    /// The actual initialized protocol state is borrowed without attach or any
    /// controller setup. Unknown completion remains pinned/poisoned until reset.
    pub(super) fn discover(&self, guard: &dyn OperationGuard) -> Result<qcom_geni::rmi4::discovery::Discovery, Error> {
        check(guard)?;
        self.verify_held()?;
        let mut p = self.0.lock();
        if let Some(cached) = &p.discovery { return Ok(cached.clone()); }
        let identity = p.identity.ok_or(Error::AccessDenied)?;
        let functions = qcom_geni::rmi4::discovery::retained_functions(
            &identity.descriptors[..identity.count], &identity.product).map_err(protocol_error)?;
        let last = Cell::new(LastPio::default());
        let error = Cell::new(None);
        let Pending { irq, protocol, .. } = &mut *p;
        let pio = Pio { base: crate::mem::map_mmio(0xa90000, 0x4000), guard,
            irq: irq.as_ref().ok_or(Error::AccessDenied)?, last: &last, error: &error,
            tx: Cell::new(0), rx: Cell::new(0), cgc: Cell::new(None), dma: Cell::new(None), policy: PioPolicy::Discover };
        let state = protocol.as_mut().ok_or(Error::AccessDenied)?;
        let mut bus = qcom_geni::rmi4::Transport::new(state.with_io(pio));
        let mut trace=qcom_geni::rmi4::discovery::Trace::new();
        let result = qcom_geni::rmi4::discovery::discover_traced(&mut bus, functions,&mut trace).map_err(protocol_error);
        // No setup/reattach/second probe, including on any parser or wire error.
        let result = result.and_then(|value| { check(guard)?; Ok(value) });
        match result {
            Ok(value) => { p.discovery = Some(value.clone()); Ok(value) }
            Err(e) => {
                p.failed = true;
                let v = last.get();
                crate::println!("qcom-touch-discover: stage={:?} status={:02x?} query0={:02x?}",trace.stage,trace.status,trace.query0);
                for (index,d) in trace.descriptors.iter().enumerate() {
                    crate::println!("qcom-touch-discover: descriptor{index} presence={} structure={} read={}/{}",d.presence_bytes,d.structure_bytes,trace.presence_read[index],trace.structure_read[index]);
                    if trace.presence_read[index] {crate::println!("qcom-touch-discover: presence{index} {:02x?}",&d.presence[..usize::from(d.presence_bytes).min(35)]);}
                    if trace.structure_read[index] {for chunk in d.structure[..usize::from(d.structure_bytes).min(512)].chunks(16) {crate::println!("qcom-touch-discover: structure{index} {:02x?}",chunk);}}
                }
                crate::println!("qcom-touch-discover: Ctrl8 {:02x?} Ctrl20 {:02x?}",&trace.control8[..usize::from(trace.control8_bytes)],&trace.control20[..usize::from(trace.control20_bytes)]);
                crate::println!("qcom-touch-discover: {e:?} last={:03x}/{:08x} IRQ={:08x} STATUS={:08x}; retained",v.offset,v.value,v.irq,v.status);
                Err(error.get().unwrap_or(e))
            }
        }
    }
    pub(super) fn poison(&self) { let mut p=self.0.lock();p.failed=true;if let Some(r)=&mut p.reporting{r.poison();} }
}

pub(super) fn encode_discovery(value: &qcom_geni::rmi4::discovery::Discovery, epoch: u64) -> [u8;4096] {
    use dross_abi::touch as wire;
    let mut bytes = [0;4096];
    bytes[..4].copy_from_slice(wire::MAGIC);
    bytes[4..8].copy_from_slice(&wire::VERSION.to_le_bytes());
    bytes[8..16].copy_from_slice(&epoch.to_le_bytes());
    bytes[16..18].copy_from_slice(&value.max_x.to_le_bytes());
    bytes[18..20].copy_from_slice(&value.max_y.to_le_bytes());
    bytes[20..24].copy_from_slice(&[value.objects,value.status,value.query0,value.functions.irq_count]);
    // retained_functions has verified this exact actual product before IO.
    bytes[24..32].copy_from_slice(b"S3706B\0\0");
    for (at,f) in [(32,value.functions.f01),(38,value.functions.f12)] {
        bytes[at..at+6].copy_from_slice(&[f.query as u8,f.command as u8,f.control as u8,
            f.data as u8,f.irq_start,f.irq_count]);
    }
    for (at,item) in [(44,Some(value.control8)),(48,Some(value.data1)),(52,value.control20),(56,value.data15)] {
        let (offset,size)=item.map(|i|(i.offset,i.size)).unwrap_or((u16::MAX,0));
        bytes[at..at+2].copy_from_slice(&offset.to_le_bytes());
        bytes[at+2..at+4].copy_from_slice(&size.to_le_bytes());
    }
    bytes[60..75].copy_from_slice(&value.control8_value);
    bytes[75..78].copy_from_slice(&value.control20_value);
    for (index,d) in value.descriptors.iter().enumerate() {
        let at=wire::DESCRIPTORS+index*wire::DESCRIPTOR_BYTES;
        bytes[at]=d.presence_bytes;
        bytes[at+2..at+4].copy_from_slice(&d.structure_bytes.to_le_bytes());
        bytes[at+4..at+39].copy_from_slice(&d.presence);
        bytes[at+40..at+552].copy_from_slice(&d.structure);
    }
    bytes
}

fn reporting_write_allowed(o:u32,v:u32,tx:u32,rx:u32,configure:bool)->bool{
    let length=|n|matches!(n,1|2|3|15|80);
    if o==0x270{return length(v)}
    if o==0x600&&v==0x10004000{return length(rx)}
    if o==0x700&&configure&&tx==2 {
        // The fixed I2C boundary additionally requires the actual oldCtrl0 RMW
        // and readback/configured/attention-clear sequence before these payloads.
        return v==0xff||v==0x060e||v&0xff==0x0d&&v<=0xffff&&(v>>8)&0x87==0x84;
    }
    discovery_write_allowed(o,v,tx,rx)
}
impl SensorHeld {
    pub(super) fn preflight_operation(&self,operation:u64)->Result<(),Error>{
        use dross_abi::touch;
        use qcom_geni::rmi4::reporting::{Phase,Reporting};
        let mut p=self.0.lock();
        if p.failed||p.stage!=Stage::Complete||p.protocol.as_ref().is_none_or(|s|s.poisoned()){return Err(Error::Busy)}
        match operation {
            touch::DISCOVER=>if p.reporting.as_ref().is_some_and(|r|r.phase()!=Phase::Prepared){return Err(Error::InvalidArgs)},
            touch::CONFIGURE=>{
                if p.reporting.is_none(){let d=p.discovery.as_ref().ok_or(Error::InvalidArgs)?;p.reporting=Some(Reporting::prepare(d).map_err(protocol_error)?);}
                if p.reporting.as_ref().unwrap().phase()!=Phase::Prepared{return Err(Error::InvalidArgs)}
            }
            touch::POLL=>if p.reporting.as_ref().is_none_or(|r|r.phase()!=Phase::Configured){return Err(Error::InvalidArgs)},
            _=>return Err(Error::InvalidArgs),
        }
        Ok(())
    }
    pub(super) fn report(&self,operation:u64,guard:&dyn OperationGuard)->Result<qcom_geni::rmi4::reporting::Report,Error>{
        check(guard)?;self.verify_held()?;
        let mut p=self.0.lock();let last=Cell::new(LastPio::default());let error=Cell::new(None);
        let (result,trace)={
            let Pending{irq,protocol,reporting,..}=&mut*p;
            let reporting=reporting.as_mut().ok_or(Error::InvalidArgs)?;
            let state=protocol.as_mut().ok_or(Error::AccessDenied)?;
            let configure=operation==dross_abi::touch::CONFIGURE;
            let pio=Pio{base:crate::mem::map_mmio(0xa90000,0x4000),guard,irq:irq.as_ref().ok_or(Error::AccessDenied)?,
                last:&last,error:&error,tx:Cell::new(0),rx:Cell::new(0),cgc:Cell::new(None),dma:Cell::new(None),
                policy:if configure{PioPolicy::Configure}else{PioPolicy::Poll}};
            let session=state.with_io(pio);
            let mut bus=qcom_geni::rmi4::Transport::new(if configure{
                qcom_geni::rmi4::reporting::FixedBus::configuration(session)
            }else{qcom_geni::rmi4::reporting::FixedBus::polling(session)});
            let result=if configure{reporting.configure(&mut bus,||{
                check(guard).map_err(|_|qcom_geni::Error::Timeout)?;Ok(crate::time::now_ns())
            })}else{reporting.poll(&mut bus)}.map_err(protocol_error);
            (result,reporting.trace.clone())
        };
        let result=result.and_then(|r|{check(guard)?;Ok(r)});
        if let Err(e)=result{
            p.failed=true;if let Some(r)=&mut p.reporting{r.poison();}
            let v=last.get();
            crate::println!("qcom-touch-report: op{operation} stage={:?} {e:?} last={:03x}/{:08x} IRQ={:08x}; retained",trace.stage,v.offset,v.value,v.irq);
            crate::println!("qcom-touch-report: C23={:02x?} C28={:02x?} C20={:02x?} C8={:02x?}",trace.control23,trace.control28,trace.control20,trace.control8);
            crate::println!("qcom-touch-report: status={:02x?} C0={:02x?} write={:02x?} expectedRead={:02x?} readback={:02x?} IRQ={:02x?} mask={:02x?}",trace.status,trace.control0,trace.expected0,trace.expected_readback,trace.readback0,trace.irq,trace.mask_readback);
            if let Some(packet)=trace.packet{for chunk in packet.chunks(16){crate::println!("qcom-touch-report: cached packet {:02x?}",chunk);}}
            return Err(error.get().unwrap_or(e))
        }
        result
    }
}
pub(super) fn encode_report(value:&qcom_geni::rmi4::reporting::Report,epoch:u64,operation:u64,time:u64)->[u8;4096]{
    use dross_abi::touch;
    let mut bytes=[0;4096];bytes[..4].copy_from_slice(if operation==touch::CONFIGURE{touch::CONFIGURED_MAGIC}else{touch::POLL_MAGIC});
    bytes[4..8].copy_from_slice(&touch::VERSION.to_le_bytes());bytes[8..16].copy_from_slice(&epoch.to_le_bytes());
    bytes[16..24].copy_from_slice(&time.to_le_bytes());bytes[24..26].copy_from_slice(&value.max.0.to_le_bytes());bytes[26..28].copy_from_slice(&value.max.1.to_le_bytes());
    bytes[28]=value.status;bytes[29]=u8::from(value.seed);bytes[30]=if value.frame.is_some(){touch::FRAME}else{touch::NO_FRAME};
    if let Some(frame)=value.frame{bytes[31]=frame.count;for(i,c)in frame.contacts[..usize::from(frame.count)].iter().enumerate(){let at=32+i*8;bytes[at]=c.id;bytes[at+1]=c.pressure;bytes[at+2..at+4].copy_from_slice(&c.x.to_le_bytes());bytes[at+4..at+6].copy_from_slice(&c.y.to_le_bytes());}}
    bytes
}
