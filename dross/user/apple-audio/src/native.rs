// SPDX-License-Identifier: GPL-2.0-only
//! Sole native adapter. All mappings and PMGR custody remain alive after the
//! bounded inventory, including on failure; there is no device-stop proof.
extern crate alloc;
use crate::{Bus, controller, i2c, pins, probe};
use alloc::format;
use dross_abi::{io, rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
#[path = "lease.rs"]
mod lease;
pub use lease::Service;

/// I2C polls sleep rather than spin: set once the lease's first renewal is done.
pub(crate) static SLEEP_POLLS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub struct DeviceRegisters {
    base: u64,
    _memory: Handle,
}

impl controller::Hardware for Owner {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn observe(
        &mut self,
        bus: Bus,
        deadline: u64,
        clock: &mut controller::Clock,
    ) -> Result<controller::Admission, controller::Kind> {
        let mut states = [controller::Power {
            raw: 0,
            uncertain: true,
            measured_ns: 0,
        }; 2];
        let domain = if bus == Bus::I2c1 {
            apple_pmgr::Domain::I2c1
        } else {
            apple_pmgr::Domain::I2c3
        };
        for (index, domain) in [apple_pmgr::Domain::Gpio, domain].into_iter().enumerate() {
            let start = clock.observe(sys::clock(), deadline)?;
            let result = self.power.read_state(domain, deadline);
            let end = clock.observe(sys::clock(), deadline)?;
            let result = result.map_err(|_| controller::Kind::Power)?;
            if result.measured_ns < start || result.measured_ns > end {
                return Err(controller::Kind::Stale);
            }
            if !pins::stable_gpio_state(result.raw, result.uncertain) {
                dross_rt::println!("audio-controller: {domain:?} power refused actual={result:?}");
                return Err(controller::Kind::Power);
            }
            states[index] = controller::Power {
                raw: result.raw,
                uncertain: result.uncertain,
                measured_ns: result.measured_ns,
            };
        }
        // No EnsureOn or pin store. Both powers must already be stable before
        // reading the GPIO bank or touching the selected controller.
        let mut raw = [0; 5];
        for (value, pin) in raw.iter_mut().zip(pins::OBSERVED_PINS) {
            clock.observe(sys::clock(), deadline)?;
            io::device_fence();
            *value = io::read32(self.pinctrl_view + 4 * pin as u64);
            io::device_fence();
            clock.observe(sys::clock(), deadline)?;
        }
        Ok(controller::Admission {
            gpio: states[0],
            i2c: states[1],
            pins: pins::Snapshot { raw },
        })
    }
    fn read(&mut self, bus: Bus, field: controller::Field) -> Result<u32, controller::Kind> {
        let index = if bus == Bus::I2c1 { 0 } else { 1 };
        i2c::Registers::read32(self.controllers[index].controller_only_io(), field.offset())
            .map_err(|_| controller::Kind::Io)
    }
    fn write(
        &mut self,
        bus: Bus,
        action: controller::Action,
        deadline: u64,
        clock: &mut controller::Clock,
    ) -> Result<(), controller::Kind> {
        struct Access<'a>(&'a mut DeviceRegisters);
        impl controller::StoreIo for Access<'_> {
            fn now(&mut self) -> u64 {
                sys::clock()
            }
            fn prepare_store(&mut self) -> Result<(), controller::Kind> {
                io::device_fence();
                Ok(())
            }
            fn store(&mut self, action: controller::Action) -> Result<(), controller::Kind> {
                io::write32(self.0.base + action.offset() as u64, action.value());
                io::device_fence();
                Ok(())
            }
        }
        let index = if bus == Bus::I2c1 { 0 } else { 1 };
        let result = controller::execute_store(
            &mut Access(self.controllers[index].controller_only_io()),
            action,
            deadline,
            clock,
        );
        dross_rt::println!(
            "audio-controller: {bus:?} {action:?} offset={:#x} write={:#x} result={result:?}; no SMSTA/TX/AP88 store",
            action.offset(),
            action.value()
        );
        result
    }
}

impl Owner {
    /// Separate nonreturning program path. No initialized codec Controller or
    /// pins::Ready is produced; the ordinary inventory method is never called.
    pub fn controller_check(self) -> ! {
        let mut engine = controller::Engine::new(self);
        let deadline = sys::clock()
            .checked_add(controller::MAX_RUN_NS)
            .unwrap_or(0);
        match engine.run(deadline) {
            Ok(proof) => dross_rt::println!(
                "audio-controller: OBSERVED controller-only configured before={:?} after={:?} pins={:?} sampled={}..{} admissions={} first={:?} last={:?}; shutdown remains observed low, no codec/NCO/MCA/DMA or speaker-protection proof",
                proof.before,
                proof.after,
                proof.pins,
                proof.started_ns,
                proof.finished_ns,
                proof.admissions,
                proof.first_admission,
                proof.last_admission
            ),
            Err(fault) => dross_rt::println!(
                "audio-controller: STOP {fault:?}; retained, no late store, rollback or retry"
            ),
        }
        engine.into_custody().retain()
    }
}
impl i2c::Registers for DeviceRegisters {
    fn read32(&mut self, offset: u16) -> Result<u32, ()> {
        if !matches!(
            offset,
            i2c::TX
                | i2c::RX
                | i2c::FIFO_COUNTS
                | i2c::XFSTA
                | i2c::SLAVE_ADDRESS_CONTROL
                | i2c::STATUS
                | i2c::IMASK
                | i2c::CONTROL
                | i2c::REVISION
        ) {
            return Err(());
        }
        io::device_fence();
        let value = io::read32(self.base + offset as u64);
        io::device_fence();
        Ok(value)
    }
    fn write32(&mut self, offset: u16, value: u32) -> Result<(), ()> {
        if !matches!(offset, i2c::TX | i2c::STATUS | i2c::IMASK | i2c::CONTROL) {
            return Err(());
        }
        io::write32(self.base + offset as u64, value);
        io::device_fence();
        Ok(())
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn wait(&mut self) {
        // In the muted-init window, about 5 µs of spinning: a 100 kHz byte is 90 µs,
        // and a scheduler tick per poll made the codec init miss its window. Once
        // the lease runs, sleep 200 µs instead: each period's gain and latch reads
        // are about 32 transfers of 0.36 ms, which spinning made 14% of a core.
        if SLEEP_POLLS.load(core::sync::atomic::Ordering::Relaxed) {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(200_000));
            return;
        }
        let until = sys::clock().saturating_add(5_000);
        while sys::clock() < until {
            core::hint::spin_loop();
        }
    }
}
fn sleep(ms: u64) {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
}
fn info(handle: Handle) -> Result<[u64; 6], Error> {
    let mut info = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(info)
}
fn deny_writable_map(handle: Handle) -> Result<(), Error> {
    match sys::vm_map(handle, 0, 4096, 0, vm::READ | vm::WRITE) {
        Err(Error::AccessDenied) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => {
            // Unexpected alias remains in the parked process. Do not touch it
            // or reinterpret a permission failure as a hardware precondition.
            dross_rt::println!("audio: unexpected writable pinctrl alias; inventory blocked");
            Err(Error::AccessDenied)
        }
    }
}
pub struct Owner {
    _hardware: Bootstrap,
    _pinctrl_memory: Handle,
    _pinctrl_derived: Handle,
    pinctrl_view: u64,
    power: apple_pmgr::client::Client,
    controllers: [i2c::Controller<DeviceRegisters>; 2],
    /// The nub pin controller page with the headphone codec's reset (pin 12).
    jack_view: Option<u64>,
}
impl Owner {
    pub fn from_bootstrap(boot: &Bootstrap) -> Result<Self, Error> {
        let hardware = Bootstrap::read(boot.handle("hardware").ok_or(Error::AccessDenied)?)?;
        if hardware.value_u64("chip") != Some(33042)
            || hardware.value("board") != Some("apple,j413")
            || hardware.value("profile") != Some(crate::PROFILE)
            || hardware.value_u64("ref-clock-hz") != Some(crate::REF_CLOCK_HZ as u64)
            || hardware.value_u64("bus-clock-hz") != Some(crate::BUS_CLOCK_HZ as u64)
            || hardware.value("codec-address-provenance") != Some("pinned-j413-dts")
            || !hardware.handles.iter().map(|(name, _)| name.as_str()).eq([
                "i2c1",
                "i2c3",
                "pinctrl-ap",
            ])
        {
            return Err(Error::InvalidArgs);
        }
        let power =
            // From the clock: pmgr answers only IDs above the last it saw, and a restarted
        // run shares the init-held endpoint with the runs before it.
        apple_pmgr::client::Client::resumed(boot.handle("power").ok_or(Error::AccessDenied)?)?;
        let pinctrl_memory = hardware.handle("pinctrl-ap").ok_or(Error::AccessDenied)?;
        let pin_info = info(pinctrl_memory)?;
        if hardware.value_u64("pinctrl-ap-base") != Some(pins::BASE)
            || hardware.value_u64("pinctrl-ap-size") != Some(4096)
            || pin_info[1] & (rights::READ | rights::MAP) as u64
                != (rights::READ | rights::MAP) as u64
            || pin_info[1] & rights::WRITE as u64 != 0
            || sys::mem_size(pinctrl_memory)? != 4096
        {
            return Err(Error::AccessDenied);
        }
        deny_writable_map(pinctrl_memory)?;
        let pinctrl_view = sys::vm_map(pinctrl_memory, 0, 4096, 0, vm::READ)?;
        let (pinctrl_derived, offset, extent) = sys::vm_memory(pinctrl_view)?;
        if offset != 0 || extent != 4096 || info(pinctrl_derived)?[1] & rights::WRITE as u64 != 0 {
            return Err(Error::AccessDenied);
        }
        deny_writable_map(pinctrl_derived)?;
        dross_rt::println!(
            "audio: pinctrl direct/derived writable-map controls AccessDenied; no physical read yet"
        );
        let map = |bus: Bus| -> Result<i2c::Controller<DeviceRegisters>, Error> {
            let name = if bus == Bus::I2c1 { "i2c1" } else { "i2c3" };
            if hardware.value_u64(&format!("{name}-base")) != Some(bus.base())
                || hardware.value_u64(&format!("{name}-size")) != Some(4096)
            {
                return Err(Error::InvalidArgs);
            }
            let resource = hardware.handle(name).ok_or(Error::AccessDenied)?;
            let memory = sys::mem_physical(resource, bus.base(), 4096)?;
            let base = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE)?;
            Ok(i2c::Controller::new(
                bus,
                DeviceRegisters {
                    base,
                    _memory: memory,
                },
            ))
        };
        let controllers = [map(Bus::I2c1)?, map(Bus::I2c3)?];
        Ok(Self {
            _hardware: hardware,
            _pinctrl_memory: pinctrl_memory,
            _pinctrl_derived: pinctrl_derived,
            pinctrl_view,
            power,
            controllers,
            jack_view: None,
        })
    }
    fn pin_snapshot(&mut self) -> Result<pins::Snapshot, ()> {
        let state = self
            .power
            .read_state(apple_pmgr::Domain::Gpio, sys::after_ms(500));
        match state {
            Ok(state) if pins::stable_gpio_state(state.raw, state.uncertain) => {}
            other => {
                dross_rt::println!("audio: AP GPIO power unavailable {other:?}; no bank read");
                return Err(());
            }
        }
        io::device_fence();
        let raw = pins::OBSERVED_PINS.map(|pin| io::read32(self.pinctrl_view + 4 * pin as u64));
        io::device_fence();
        Ok(pins::Snapshot { raw })
    }
    /// Run once, with no service endpoint and no application authority. A
    /// failed or uncertain operation is reported and never retried or reset.
    pub fn inventory(&mut self) {
        let Ok(pins) = self.pin_snapshot() else {
            dross_rt::println!("audio: inventory unavailable; retaining resources, no MMIO access");
            return;
        };
        dross_rt::println!("audio: J413 pin snapshot {pins:?}; no pin or codec writes");
        for index in 0..2 {
            let bus = self.controllers[index].bus();
            let domain = if bus == Bus::I2c1 {
                apple_pmgr::Domain::I2c1
            } else {
                apple_pmgr::Domain::I2c3
            };
            // Establish power before touching a controller register. This is
            // the sole shared owner's bounded force-on operation, not MMIO.
            match self.power.ensure_on(domain, sys::after_ms(500)) {
                Ok(state) if pins::stable_gpio_state(state.raw, state.uncertain) => {
                    dross_rt::println!("audio: {bus:?} shared power {state:?}");
                }
                other => {
                    dross_rt::println!(
                        "audio: {bus:?} power unavailable {other:?}; retaining custody"
                    );
                    continue;
                }
            }
            match self.controllers[index].inspect() {
                Ok(snapshot) => dross_rt::println!("audio: {bus:?} preflight {snapshot:?}"),
                Err(error) => {
                    dross_rt::println!(
                        "audio: {bus:?} inspect failed {error:?}; retaining custody"
                    );
                    continue;
                }
            }
            let ready = match pins.validate(bus) {
                Ok(ready) => ready,
                Err(error) => {
                    dross_rt::println!(
                        "audio: {bus:?} pin prerequisite {error:?}; no controller initialization or codec transaction"
                    );
                    continue;
                }
            };
            // Reobserve the actual inputs immediately before initialization;
            // a stale configuration snapshot does not authorize a transfer.
            if self.pin_snapshot() != Ok(pins) {
                dross_rt::println!("audio: {bus:?} pin snapshot changed; retaining custody");
                continue;
            }
            if let Err(error) = self.controllers[index].initialize(ready) {
                dross_rt::println!(
                    "audio: {bus:?} initialization failed {error:?}; retaining custody"
                );
                continue;
            }
            for address in bus.addresses() {
                let result = probe::codec(&mut self.controllers[index], address);
                dross_rt::println!(
                    "audio: {bus:?} board-reference codec {address:#04x} inventory {result:?}"
                );
                if self.controllers[index].poisoned() {
                    break;
                }
            }
        }
        dross_rt::println!(
            "audio: inventory ended; outputs unavailable, resources retained; no stop or protection proof"
        );
    }
    /// Codec identification inside the kernel's one muted-init window. AP88 is
    /// raised only by the kernel, which cuts it at the deadline; this owner never
    /// revokes early, so the run also observes the kernel cutoff. NCO, MCA and
    /// ADMAC stay unpowered: without a serial clock the amplifiers stay silent.
    pub fn muted_inventory(&mut self, descriptor: Handle) {
        use dross_abi::audio_cutoff as op;
        let d = match Bootstrap::read(descriptor) {
            Ok(d) if d.value("profile") == Some("j413-ap88-muted-init-v1") => d,
            other => {
                dross_rt::println!("audio-muted: wrong cutoff descriptor {:?}", other.err());
                return;
            }
        };
        let Some(cutoff) = d.handle("cutoff") else {
            dross_rt::println!("audio-muted: descriptor has no cutoff");
            return;
        };
        match info(cutoff) {
            Ok(i) if i[5] == op::NATIVE_MUTED_INIT_SCOPE => {}
            other => {
                dross_rt::println!("audio-muted: cutoff scope refused {other:?}");
                return;
            }
        }
        let epoch = match sys::audio_cutoff_claim(cutoff) {
            Ok(e) => e,
            Err(e) => {
                dross_rt::println!("audio-muted: CLAIM failed {e:?}");
                return;
            }
        };
        let show = |label: &str, epoch: u64| match sys::audio_cutoff_query(cutoff, epoch) {
            Ok(s) => dross_rt::println!(
                "audio-muted: {label} phase={} error={} flags={:#x} high_at={} deadline={} cut_deadline={} cut_start={} cut_done={} cut_reason={} writes={}/{}",
                s.phase,
                s.error,
                s.flags,
                s.armed_ns,
                s.armed_deadline_ns,
                s.last_deadline_ns,
                s.low_started_ns,
                s.low_completed_ns,
                s.reserved[0],
                s.low_writes,
                s.high_writes
            ),
            Err(e) => dross_rt::println!("audio-muted: {label} QUERY failed {e:?}"),
        };
        show("claimed", epoch);
        // Shutdown still low: power and inspect both controllers first so the
        // high window holds only pin checks and codec reads.
        for index in 0..2 {
            let bus = self.controllers[index].bus();
            let domain = if bus == Bus::I2c1 {
                apple_pmgr::Domain::I2c1
            } else {
                apple_pmgr::Domain::I2c3
            };
            match self.power.ensure_on(domain, sys::after_ms(500)) {
                Ok(state) if pins::stable_gpio_state(state.raw, state.uncertain) => {}
                other => {
                    dross_rt::println!("audio-muted: {bus:?} power unavailable {other:?}");
                    return;
                }
            }
            match self.controllers[index].inspect() {
                Ok(s) => dross_rt::println!("audio-muted: {bus:?} preflight {s:?}"),
                Err(e) => {
                    dross_rt::println!("audio-muted: {bus:?} inspect failed {e:?}");
                    return;
                }
            }
        }
        match self.pin_snapshot() {
            Ok(p) if p.raw[4] & 1 == 0 => {
                dross_rt::println!("audio-muted: before window pins={:x?}", p.raw)
            }
            other => {
                dross_rt::println!("audio-muted: shutdown not observed low {other:?}");
                return;
            }
        }
        let requested = sys::clock();
        let deadline = match sys::audio_cutoff_begin(cutoff, epoch) {
            Ok(d) => d,
            Err(e) => {
                dross_rt::println!("audio-muted: BEGIN_MUTED_INIT failed {e:?}");
                show("begin-failed", epoch);
                return;
            }
        };
        let high = sys::clock();
        dross_rt::println!(
            "audio-muted: window requested={requested} returned={high} deadline={deadline} budget_ns={}",
            deadline.saturating_sub(high)
        );
        sleep(2);
        let pins = match self.pin_snapshot() {
            Ok(p) => p,
            Err(()) => {
                dross_rt::println!("audio-muted: pin snapshot unavailable in window");
                return self.await_cutoff(cutoff, epoch, deadline, &show);
            }
        };
        dross_rt::println!(
            "audio-muted: in window +{}ns pins={:x?}",
            sys::clock() - high,
            pins.raw
        );
        for index in 0..2 {
            let bus = self.controllers[index].bus();
            let ready = match pins.validate(bus) {
                Ok(r) => r,
                Err(e) => {
                    dross_rt::println!("audio-muted: {bus:?} pin prerequisite {e:?}");
                    continue;
                }
            };
            if let Err(e) = self.controllers[index].initialize(ready) {
                dross_rt::println!("audio-muted: {bus:?} initialization failed {e:?}");
                continue;
            }
            // Read-only, and before the amplifiers: a NACK poisons the bus.
            if bus == Bus::I2c3 && !self.jack_probe(index) {
                continue;
            }
            for address in bus.addresses() {
                let result = probe::codec(&mut self.controllers[index], address);
                dross_rt::println!(
                    "audio-muted: +{}ns {bus:?} codec {address:#04x} {result:x?}",
                    sys::clock() - high
                );
                if result.is_err() || self.controllers[index].poisoned() {
                    break;
                }
                let mut delay = |ms: u64| sleep(ms);
                let mut access: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                    (&mut self.controllers[index], &mut delay);
                let init = crate::codec::muted_init(&mut access, address);
                dross_rt::println!(
                    "audio-muted: +{}ns {bus:?} codec {address:#04x} muted init {init:x?}",
                    sys::clock() - high
                );
                if init.is_err() {
                    break;
                }
            }
        }
        dross_rt::println!("audio-muted: reads done +{}ns", sys::clock() - high);
        self.await_cutoff(cutoff, epoch, deadline, &show)
    }
    /// Map the `hardware/apple-audio-jack` capsule: the nub pin page holding the
    /// headphone codec's reset.
    pub fn attach_jack(&mut self, descriptor: Handle) -> Result<(), Error> {
        let d = Bootstrap::read(descriptor)?;
        if d.value("profile") != Some("j413-jack-reset-v1")
            || d.value_u64("base") != Some(0x23d1f0000)
            || d.value_u64("size") != Some(4096)
            || d.value_u64("pin") != Some(12)
        {
            return Err(Error::InvalidArgs);
        }
        let memory = sys::mem_physical(d.handle("nub").ok_or(Error::AccessDenied)?, 0x23d1f0000, 4096)?;
        self.jack_view = Some(sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE)?);
        Ok(())
    }
    /// Drive the headphone codec's reset high (released), then wait its 3 ms
    /// boot time. Returns the pin register before and after.
    fn release_jack_reset(&mut self) -> Option<(u32, u32)> {
        let pin = self.jack_view? + crate::jack::RESET_PIN_OFFSET;
        io::device_fence();
        let before = io::read32(pin);
        if !crate::jack::reset_released(before) {
            io::write32(pin, crate::jack::released(before));
        }
        io::device_fence();
        let after = io::read32(pin);
        sleep(4);
        Some((before, after))
    }
    /// The CS42L84 headphone codec: its reset released (when the capsule is
    /// here), its ID, then tip sense. False if the bus is now poisoned.
    fn jack_probe(&mut self, index: usize) -> bool {
        let reset = self.release_jack_reset();
        dross_rt::println!("audio: headphone codec reset pin before/after {reset:x?}");
        let result = crate::jack::identify(&mut self.controllers[index]);
        dross_rt::println!("audio: headphone codec {:#04x} identity {result:x?}", crate::jack::ADDRESS);
        if result.is_ok() {
            let observed = crate::jack::observe(&mut self.controllers[index]);
            dross_rt::println!("audio: headphone plug status/tip-sense/tip-sense2/block-en3 as found {observed:x?}");
            let set = crate::jack::setup_tip_sense(&mut self.controllers[index]);
            let tip = set.as_ref().ok().map(|v| crate::jack::tip(v[0]));
            dross_rt::println!("audio: headphone tip sense on {set:x?}; tip plugged {tip:?}");
        }
        !self.controllers[index].poisoned()
    }
    /// Watch AP88 through the read-only pin view until the kernel's deadline
    /// cut drives it low. REVOKE only if it is still high 50 ms past due.
    fn await_cutoff(&mut self, cutoff: Handle, epoch: u64, deadline: u64, show: &dyn Fn(&str, u64)) {
        let shutdown = self.pinctrl_view + 4 * pins::SHUTDOWN_PIN as u64;
        let limit = deadline.saturating_add(50_000_000);
        loop {
            io::device_fence();
            let raw = io::read32(shutdown);
            io::device_fence();
            let now = sys::clock();
            if raw & 1 == 0 {
                dross_rt::println!(
                    "audio-muted: AP88 observed low at {now} ({}ns after deadline) raw={raw:#x}",
                    now as i64 - deadline as i64
                );
                break;
            }
            if now > limit {
                dross_rt::println!("audio-muted: CUTOFF FAIL AP88 still high raw={raw:#x}; REVOKE");
                let r = sys::audio_cutoff_revoke(cutoff, epoch);
                dross_rt::println!("audio-muted: REVOKE {r:?}");
                break;
            }
            sleep(1);
        }
        show("after", epoch);
    }
    /// Silent transport check: with AP88 observed low (every amplifier in
    /// hardware shutdown), run NCO 1, MCA cluster 1 and ADMAC channel 4 over a
    /// zeroed buffer behind SIO DART stream 2 and time the period reports.
    pub fn silent_transport(&mut self, descriptor: Handle) {
        use crate::speaker::{self as sp, admac as ad};
        let d = match Bootstrap::read(descriptor) {
            Ok(d) if d.value("profile") == Some("j413-speaker-playback-v1") => d,
            other => {
                dross_rt::println!("audio-transport: wrong descriptor {:?}", other.err());
                return;
            }
        };
        let map = |name: &str| -> Result<u64, Error> {
            let base = d.value_u64(&format!("{name}-base")).ok_or(Error::InvalidArgs)?;
            let size = d.value_u64(&format!("{name}-size")).ok_or(Error::InvalidArgs)?;
            let memory = sys::mem_physical(d.handle(name).ok_or(Error::AccessDenied)?, base, size)?;
            sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE)
        };
        let (admac, mca, switch, nco) = match (map("admac"), map("mca"), map("switch"), map("nco")) {
            (Ok(a), Ok(m), Ok(s), Ok(n)) => (a, m, s, n),
            other => {
                dross_rt::println!("audio-transport: window map failed {other:?}");
                return;
            }
        };
        let ap88 = |s: &Self| {
            io::device_fence();
            io::read32(s.pinctrl_view + 4 * pins::SHUTDOWN_PIN as u64)
        };
        if ap88(self) & 1 != 0 {
            dross_rt::println!("audio-transport: AP88 not low; refusing");
            return;
        }
        let (Some(dma), Some(group)) = (d.handle("dma"), d.value_u64("dma")) else {
            dross_rt::println!("audio-transport: no DMA group");
            return;
        };
        // Translation is installed while sio_adma is still unpowered.
        let mut space = match dross_rt::pci::DmaSpace::platform(dma, group, 16384) {
            Ok(s) => s,
            Err(e) => {
                dross_rt::println!("audio-transport: DART domain failed {e:?}");
                return;
            }
        };
        let bytes = (sp::PERIOD_BYTES * sp::PERIODS as u64) as usize;
        let buffer = match space.alloc_with(bytes, dross_abi::dma::READ) {
            Ok(b) => b,
            Err(e) => {
                dross_rt::println!("audio-transport: buffer failed {e:?}");
                return;
            }
        };
        unsafe { core::ptr::write_bytes(buffer.ptr as *mut u8, 0, bytes) };
        dross_rt::println!("audio-transport: silence buffer iova={:#x} bytes={bytes}", buffer.iova);
        for domain in [apple_pmgr::Domain::AudioDma] {
            if let Err(e) = self.power.ensure_on(domain, sys::after_ms(500)) {
                dross_rt::println!("audio-transport: {domain:?} power failed {e:?}");
                return;
            }
        }
        let w = |base: u64, off: u64, v: u32| {
            io::write32(base + off, v);
            io::device_fence();
        };
        let r = |base: u64, off: u64| {
            io::device_fence();
            io::read32(base + off)
        };
        let m = |base: u64, off: u64, mask: u32, v: u32| {
            let old = r(base, off);
            w(base, off, (old & !mask) | (v & mask));
        };
        dross_rt::println!("audio-transport: ADMAC TX SRAM {} bytes", r(admac, ad::TX_SRAM_SIZE));
        // NCO channel 1 at 12.288 MHz, then the externally clocked MCA1 domain.
        let n = nco + sp::NCO_STRIDE * sp::FE as u64;
        let words = match crate::nco::Image::for_j413_rate(sp::BCLK_HZ) {
            Ok(i) => i.words(),
            Err(e) => {
                dross_rt::println!("audio-transport: NCO rate {e:?}");
                return;
            }
        };
        for (i, v) in words.into_iter().enumerate() {
            w(n, 4 + 4 * i as u64, v);
        }
        m(n, 0, 1 << 31, 1 << 31);
        dross_rt::println!("audio-transport: NCO1 ctrl={:#x} words={words:x?}", r(n, 0));
        if let Err(e) = self.power.ensure_on(apple_pmgr::Domain::Mca1, sys::after_ms(500)) {
            dross_rt::println!("audio-transport: Mca1 power failed {e:?}");
            return;
        }
        // BE startup, FE hw_params, BE prepare (clocks), as Linux orders them.
        for be in sp::BE {
            let c = mca + sp::cluster(be);
            w(c, sp::PORT_DATA_SEL, sp::PORT_DATA);
            w(c, sp::PORT_CLOCK_SEL, sp::PORT_CLOCK);
            m(c, sp::PORT_ENABLES, sp::PORT_ENABLE_BITS, sp::PORT_ENABLE_BITS);
        }
        let fe = mca + sp::cluster(sp::FE);
        let tx = fe + sp::TXA;
        let (mask, conf) = sp::tx_serdes_conf();
        m(tx, sp::TX_SERDES_CONF, mask, conf);
        for (i, v) in sp::tx_slot_masks().into_iter().enumerate() {
            w(tx, sp::TX_SERDES_SLOTMASK + 4 * i as u64, v);
        }
        w(switch, sp::DMA_ADAPTER.0, sp::DMA_ADAPTER.1);
        for (off, v) in &sp::FE_CLOCK[1..] {
            w(fe, *off, *v);
        }
        w(fe, sp::FE_CLOCK[0].0, sp::FE_CLOCK[0].1);
        m(fe, sp::SYNCGEN_STATUS, 1, 1);
        m(fe, sp::STATUS, 1, 1);
        // ADMAC channel 4.
        let ch = admac + ad::chan(sp::CHANNEL);
        w(admac, ad::TX_STOP, ad::start_bit(sp::CHANNEL));
        w(ch, ad::CARVEOUT, ad::CARVEOUT_VALUE);
        m(ch, ad::BUS_WIDTH, 0xff, ad::BUS_WIDTH_VALUE);
        w(ch, ad::FIFOCTL, ad::FIFOCTL_VALUE);
        w(ch, ad::CTL, 1);
        w(ch, ad::CTL, 0);
        let desc = admac + ad::desc_write(sp::CHANNEL);
        let report = admac + ad::report_read(sp::CHANNEL);
        let mut submitted = 0u64;
        let mut submit = |count: u64| {
            for _ in 0..count {
                let at = buffer.iova + (submitted % sp::PERIODS as u64) * sp::PERIOD_BYTES;
                w(desc, 0, at as u32);
                w(desc, 0, (at >> 32) as u32);
                w(desc, 0, sp::PERIOD_BYTES as u32);
                w(desc, 0, ad::NOTIFY);
                submitted += 1;
            }
        };
        submit(sp::PERIODS as u64);
        dross_rt::println!(
            "audio-transport: rings desc={:#x} report={:#x} conf={:#x} ports={:#x}/{:#x}",
            r(ch, ad::DESC_RING),
            r(ch, ad::REPORT_RING),
            r(tx, sp::TX_SERDES_CONF),
            r(mca + sp::cluster(0), sp::PORT_ENABLES),
            r(mca + sp::cluster(1), sp::PORT_ENABLES)
        );
        w(ch, ad::INTSTATUS1, ad::DESC_DONE | ad::ERR);
        // Early trigger: SYNC_SEL 0 -> 7, SERDES reset, 50 us, SYNC_SEL 0 -> FE+1, 100 us.
        let spin = |ns: u64| {
            let until = sys::clock() + ns;
            while sys::clock() < until {
                core::hint::spin_loop();
            }
        };
        m(tx, sp::TX_SERDES_CONF, sp::SYNC_SEL_MASK, 0);
        m(tx, sp::TX_SERDES_CONF, sp::SYNC_SEL_MASK, 7 << 16);
        m(tx, sp::SERDES_STATUS, sp::SERDES_EN | sp::SERDES_RST, sp::SERDES_RST);
        spin(50_000);
        m(tx, sp::TX_SERDES_CONF, sp::SYNC_SEL_MASK, 0);
        m(tx, sp::TX_SERDES_CONF, sp::SYNC_SEL_MASK, (sp::FE + 1) << 16);
        spin(100_000);
        let started = sys::clock();
        w(admac, ad::TX_START, ad::start_bit(sp::CHANNEL));
        m(tx, sp::SERDES_STATUS, sp::SERDES_EN | sp::SERDES_RST, sp::SERDES_EN);
        let (mut periods, mut first, mut last, mut errors) = (0u64, 0u64, 0u64, 0u32);
        let mut reports = [[0u32; 4]; 3];
        while sys::clock() < started + 300_000_000 {
            let ring = r(ch, ad::REPORT_RING);
            let status = r(ch, ad::INTSTATUS1);
            if status & ad::ERR != 0 || ring & (1 << 10) != 0 {
                errors += 1;
                dross_rt::println!("audio-transport: ERR status={status:#x} report_ring={ring:#x}");
                break;
            }
            if ring & (1 << 8) == 0 {
                let words = [r(report, 0), r(report, 0), r(report, 0), r(report, 0)];
                let now = sys::clock();
                if periods == 0 {
                    first = now;
                }
                last = now;
                if (periods as usize) < reports.len() {
                    reports[periods as usize] = words;
                }
                periods += 1;
                w(ch, ad::INTSTATUS1, ad::DESC_DONE);
                submit(1);
            }
            spin(20_000);
        }
        m(tx, sp::SERDES_STATUS, sp::SERDES_EN, 0);
        w(admac, ad::TX_STOP, ad::start_bit(sp::CHANNEL));
        let interval = if periods > 1 { (last - first) / (periods - 1) } else { 0 };
        let frames = sp::PERIOD_BYTES / sp::FRAME_BYTES;
        dross_rt::println!(
            "audio-transport: periods={periods} errors={errors} first_after={}ns interval={interval}ns rate_hz={} reports={reports:x?} residue={:#x} ap88={:#x}",
            first.saturating_sub(started),
            if interval > 0 { frames * 1_000_000_000 / interval } else { 0 },
            r(ch, ad::RESIDUE),
            ap88(self)
        );
        let _retained = (space, buffer);
        loop {
            sleep(1000)
        }
    }
    pub fn retain(self) -> ! {
        let _retained = self;
        loop {
            sleep(1000)
        }
    }
}
