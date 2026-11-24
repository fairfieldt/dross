// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 spmid. Only this process sees MMIO and the GIC line. Init wires one channel per profile.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{
    Error, Handle,
    abi::{self, io, pmic, vm},
    bootstrap::Bootstrap,
    println,
    service::Service,
    sys,
};
use qcom_pmic::policy::{self, Client, Operation};
use qcom_spmi::{
    Arbiter, Regs, SDM845,
    controls::{self, Bus, CtlError, Profile, VibraReport},
    grants, inventory,
};
dross_rt::main!(run);

const CLEAN: &[u8] = b"spmid-quiet-v1";
const IRQ: u64 = 2;
const MOTOR: u64 = 1;
const WRITE_PPIDS: [u16; 4] = [0x008, 0x0c4, 0x0c5, 0x3c0];
const fn key_bit(index: usize) -> u64 {
    2 << index
}

#[repr(C)]
struct Journal {
    pending: AtomicU64,
    touched: AtomicU64,
}

impl Journal {
    fn map(boot: &Bootstrap) -> Result<&'static Self, Error> {
        let handle = boot
            .handle("resource/qcom-spmi-journal")
            .ok_or(Error::NotFound)?;
        let at = sys::vm_map(handle, 0, 4096, 0, vm::READ | vm::WRITE)?;
        // SAFETY: this is the boot-created zeroed normal Memory page. It stays mapped for
        // this run. All accesses to its two words, including across runs, are atomic.
        Ok(unsafe { &*(at as *const Self) })
    }

    fn touched(&self, bit: u64) -> bool {
        self.touched.load(Ordering::Acquire) & bit != 0
    }
    fn touch(&self, bit: u64) {
        self.touched.fetch_or(bit, Ordering::Release);
        io::device_fence();
    }
    fn clear(&self, bit: u64) {
        self.touched.fetch_and(!bit, Ordering::Release);
    }
}
const CLIENTS: [(Client, &str); 6] = [
    (Client::Reset, "resource/qcom-spmi-reset"),
    (Client::Keys, "spmi-keys"),
    (Client::KeyIrq, "spmi-keys-irq"),
    (Client::Vibra, "spmi-vibra"),
    (Client::Battery, "spmi-battery"),
    (Client::Inventory, "spmi-inventory"),
];

struct Mmio {
    fixed: [(u64, u64, u64); 4],
    channels: Handle,
    pages: [u64; qcom_spmi::MAX_PERIPHS],
    journal: &'static Journal,
}

impl Mmio {
    fn new(boot: &Bootstrap) -> Result<Self, Error> {
        let mut fixed = [(0, 0, 0); 4];
        let mut channels = None;
        for row in grants::OWNER {
            let grants::Kind::Mmio { base, len } = row.kind else {
                continue;
            };
            let handle = boot.handle(row.name).ok_or(Error::NotFound)?;
            if base == SDM845.chnls {
                channels = Some(handle);
                continue;
            }
            let flags = vm::READ
                | if row.rights & grants::WRITE != 0 {
                    vm::WRITE
                } else {
                    0
                };
            let mapped = sys::vm_map(handle, 0, len, 0, flags)?;
            *fixed
                .iter_mut()
                .find(|(_, _, mapped)| *mapped == 0)
                .unwrap() = (base, len, mapped);
        }
        Ok(Self {
            fixed,
            channels: channels.ok_or(Error::NotFound)?,
            pages: [0; qcom_spmi::MAX_PERIPHS],
            journal: Journal::map(boot)?,
        })
    }

    /// Verify an interrupted command finished before the new run submits any command.
    fn recover(&mut self) -> Result<(), Error> {
        let status = self.journal.pending.load(Ordering::Acquire);
        if status == 0 {
            return Ok(());
        }
        let observer = status.checked_sub(SDM845.obsrvr).is_some_and(|offset| {
            offset < 0x10000 && offset % qcom_spmi::OBS_APID_STRIDE == qcom_spmi::REG_STATUS
        });
        let channel = status.checked_sub(SDM845.chnls).is_some_and(|offset| {
            offset % qcom_spmi::CHNL_APID_STRIDE == qcom_spmi::REG_STATUS
                && self
                    .pages
                    .get((offset / qcom_spmi::CHNL_APID_STRIDE) as usize)
                    .is_some_and(|&at| at != 0)
        });
        if !observer && !channel {
            return Err(Error::InvalidArgs);
        }
        for _ in 0..qcom_spmi::TIMEOUT_POLLS {
            if self.read32(status) & qcom_spmi::STATUS_DONE != 0 {
                self.complete();
                return Ok(());
            }
            self.pause();
        }
        Err(Error::TimedOut)
    }

    fn address(&self, address: u64) -> u64 {
        if let Some((base, _, mapped)) = self
            .fixed
            .iter()
            .find(|&&(base, len, _)| (base..base + len).contains(&address))
        {
            return mapped + (address - base);
        }
        let offset = address
            .checked_sub(SDM845.chnls)
            .expect("SPMI register outside mapped blocks");
        let mapped = self.pages[(offset / qcom_spmi::CHNL_APID_STRIDE) as usize];
        let within = offset % qcom_spmi::CHNL_APID_STRIDE;
        assert!(
            mapped != 0 && within < 4096,
            "SPMI register outside mapped channel"
        );
        mapped + within
    }
}

impl Regs for Mmio {
    fn read32(&mut self, address: u64) -> u32 {
        io::device_fence();
        // SAFETY: address resolves to an aligned 32-bit register of a live device mapping.
        let word = unsafe { core::ptr::read_volatile(self.address(address) as *const u32) };
        io::device_fence();
        word
    }

    fn write32(&mut self, address: u64, value: u32) {
        // SAFETY: only observer commands and writable channel pages are written by the arbiter.
        unsafe { core::ptr::write_volatile(self.address(address) as *mut u32, value) };
        io::device_fence();
    }

    fn map_channel(&mut self, page: u64) -> bool {
        let Some(offset) = page.checked_sub(SDM845.chnls) else {
            return false;
        };
        let stride = qcom_spmi::CHNL_APID_STRIDE;
        if offset % stride != 0 {
            return false;
        }
        let Some(mapped) = self.pages.get_mut((offset / stride) as usize) else {
            return false;
        };
        if *mapped == 0 {
            let Ok(at) = sys::vm_map(self.channels, offset, 4096, 0, vm::READ) else {
                return false;
            };
            *mapped = at;
        }
        true
    }

    fn begin(&mut self, status: u64) -> Result<(), qcom_spmi::Error> {
        self.journal
            .pending
            .compare_exchange(0, status, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| qcom_spmi::Error::Timeout(0))?;
        io::device_fence();
        Ok(())
    }

    fn complete(&mut self) {
        io::device_fence();
        self.journal.pending.store(0, Ordering::Release);
    }

    fn pause(&mut self) {
        let end = sys::clock().saturating_add(1000);
        while sys::clock() < end {
            core::hint::spin_loop();
        }
    }
}

struct Reply(Handle);

impl Reply {
    fn send(&self, result: Result<u64, Error>) {
        let _ = sys::channel_write(self.0, &pmic::reply(result), &[]);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}

struct Pulse {
    reply: Reply,
    end: u64,
    started: VibraReport,
}

struct Owner {
    bus: Arbiter<Mmio>,
    irq: Option<Handle>,
    irq_outstanding: bool,
    irq_event: u64,
    key_irq: bool,
    journal: &'static Journal,
    motor_faulted: bool,
    pulse: Option<Pulse>,
    last_failure: u64,
    retained: bool,
    charge: policy::ChargeGuard,
}

impl Owner {
    fn start(boot: &Bootstrap, notify: Handle, key_irq: bool) -> Result<Self, Error> {
        // Binding INTID 513 also excludes a replacement while its predecessor still owns
        // the device. The binding lasts until all bus activity has stopped or the task exits.
        let resource = boot
            .handle("resource/qcom-spmi-irq")
            .ok_or(Error::NotFound)?;
        let irq = sys::irq_bind(resource, grants::SPMI_INTID as u32, notify, IRQ, 0)?;
        let regs = Mmio::new(boot)?;
        let journal = regs.journal;
        let mut bus = Arbiter::probe(regs, SDM845, 0).map_err(|(_, error)| {
            println!("spmid: arbiter probe failed ({error:?})");
            Error::NotSupported
        })?;

        // Map writable pages only for the existing profiles (and the battery's two charger
        // peripherals, whose writes policy::battery_value_allowed limits). Foreign APIDs are read-only.
        for ppid in WRITE_PPIDS.into_iter().chain(policy::BATTERY_WRITE_PPIDS) {
            if let Some(apid) = bus.apid_for(ppid) {
                let regs = bus.regs();
                let offset = u64::from(apid) * qcom_spmi::CHNL_APID_STRIDE;
                regs.pages[apid as usize] =
                    sys::vm_map(regs.channels, offset, 4096, 0, vm::READ | vm::WRITE)?;
            }
        }
        let mut owner = Self {
            bus,
            irq: Some(irq),
            irq_outstanding: false,
            irq_event: 0,
            key_irq,
            journal,
            motor_faulted: false,
            pulse: None,
            last_failure: 0,
            retained: false,
            charge: policy::ChargeGuard::default(),
        };
        if let Err(error) = owner.bus.regs().recover() {
            println!("spmid: previous command status ({error:?})");
            owner.retain("previous command completion could not be confirmed");
        } else if owner.clean_actuators() {
            println!("spmid: SDM845 arbiter {:#010x}", owner.bus.version());
            // A charge watchdog an earlier owner left armed is watched from now (policy::ChargeGuard).
            let mut wd = [0u8; 1];
            let armed = owner.bus.read(2, 0x1651, &mut wd).is_ok() && wd[0] & 1 != 0;
            owner.charge = policy::ChargeGuard::new(armed, sys::clock());
        } else {
            owner.retain("previous actuator cleanup could not be confirmed");
        }
        Ok(owner)
    }

    fn error(&mut self, error: CtlError) -> Error {
        use qcom_spmi::Error as S;
        if let CtlError::Spmi(error) = error {
            let (kind, status) = inventory::failure_code(error);
            self.last_failure = kind << 32 | u64::from(status);
            return match error {
                S::Denied(_) | S::NotOwner | S::Forbidden => Error::AccessDenied,
                S::Failed(_) | S::Dropped(_) => Error::Busy,
                S::Timeout(_) => {
                    self.retain("arbiter transaction timed out");
                    Error::TimedOut
                }
                S::NoPeripheral => Error::NotFound,
                S::Invalid => Error::InvalidArgs,
                S::UnsupportedVersion(_) => Error::NotSupported,
            };
        }
        match error {
            CtlError::NotAllowed => Error::AccessDenied,
            CtlError::Invalid => Error::InvalidArgs,
            other => {
                self.last_failure = if matches!(other, CtlError::Readback(..)) {
                    10
                } else {
                    11
                } << 32;
                println!("spmid: {other:?}");
                Error::Busy
            }
        }
    }

    fn retain(&mut self, why: &str) {
        if !self.retained {
            println!("spmid: {why}; SPMI state retained until machine reset");
        }
        self.retained = true;
        if let Some(irq) = self.irq.take() {
            let _ = sys::close(irq);
        }
    }

    fn motor_off(&mut self) -> Result<VibraReport, Error> {
        let result = controls::vibra_stop(&mut self.bus)
            .map_err(|e| self.error(e))
            .and_then(|report| {
                if report.enable == 0 && report.play == 0 {
                    Ok(report)
                } else {
                    Err(Error::Busy)
                }
            });
        self.motor_faulted = result.is_err();
        if self.motor_faulted {
            println!("spmid: haptics stop could not be confirmed");
        } else {
            self.journal.clear(MOTOR);
        }
        result
    }

    fn finish_pulse(&mut self) {
        if let Some(pulse) = self.pulse.take() {
            let result = if self.retained {
                Err(Error::Busy)
            } else {
                self.motor_off()
            };
            pulse
                .reply
                .send(result.map(|after| pack(pulse.started) | pack(after) << 24));
        }
    }

    fn start_pulse(&mut self, reply: Reply, deadline: u64, sample: u8, ms: u32) {
        if self.pulse.is_some() || self.motor_faulted {
            reply.send(Err(Error::Busy));
            return;
        }
        if sys::clock().saturating_add(u64::from(ms) * 1_000_000 + 10_000_000) >= deadline {
            reply.send(Err(Error::TimedOut));
            return;
        }
        self.journal.touch(MOTOR);
        match controls::vibra_start(&mut self.bus, sample, ms) {
            Ok(started) => {
                self.pulse = Some(Pulse {
                    reply,
                    end: sys::after_ms(u64::from(ms)),
                    started,
                });
            }
            Err(e) => {
                let error = self.error(e);
                if matches!(e, CtlError::Refused(_) | CtlError::Invalid) {
                    // The refusal occurred before any haptics writes.
                    self.journal.clear(MOTOR);
                } else if !self.retained {
                    let _ = self.motor_off();
                }
                reply.send(Err(error));
            }
        }
    }

    fn pending_irqs(&mut self) -> u64 {
        let mut pending = 0;
        for (i, source) in controls::IRQ_SOURCES.iter().enumerate() {
            if Bus::irq_status(&mut self.bus, source.ppid).is_ok_and(|status| status != 0) {
                pending |= 1 << i;
            }
        }
        let (foreign, _) = self.bus.foreign_pending(controls::irq_ppids(Profile::Irq));
        pending | (u64::from(foreign != 0) << 3)
    }

    fn irq_arrived(&mut self) {
        if self.key_irq && self.irq.is_some() {
            self.irq_outstanding = true;
            let pending = self.pending_irqs();
            self.irq_event = if pending == 0 { 1 << 4 } else { pending };
        }
    }

    fn dispatch(&mut self, op: Operation) -> Result<u64, Error> {
        match op {
            Operation::Version => Ok(self.bus.version().into()),
            Operation::Peripheral(ppid, n) => policy::peripheral(&self.bus, ppid, n),
            Operation::LastFailure => Ok(self.last_failure),
            Operation::Read(slave, address, len) => {
                let mut bytes = [0; 8];
                self.bus
                    .read(slave, address, &mut bytes[..len])
                    .map_err(|e| self.error(e.into()))?;
                Ok(u64::from_le_bytes(bytes))
            }
            Operation::BatteryWrite(address, value) if !policy::battery_write_reads_back(address) => {
                self.bus.write(2, address, &[value]).map_err(|e| self.error(e.into()))?;
                Ok(u64::from(value))
            }
            Operation::BatteryWrite(address, value) => {
                let wrote = self.bus.write(2, address, &[value]);
                let mut readback = [0u8; 1];
                let read = self.bus.read(2, address, &mut readback);
                match (wrote, read) {
                    (Ok(()), Ok(())) if readback[0] == value => Ok(u64::from(value)),
                    (Err(e), _) | (_, Err(e)) => Err(self.error(e.into())),
                    _ => Err(self.error(CtlError::Readback(2, address, value, readback[0]))),
                }
            }
            Operation::KeyControl(request) => {
                let touched = match request {
                    controls::Request::Write { slave, address, .. } => {
                        Some(qcom_spmi::ppid(slave, address))
                    }
                    controls::Request::IrqEnable { ppid, .. }
                    | controls::Request::IrqClear { ppid, .. } => Some(ppid),
                    _ => None,
                };
                if let Some(i) = controls::IRQ_SOURCES
                    .iter()
                    .position(|source| Some(source.ppid) == touched)
                {
                    self.journal.touch(key_bit(i));
                }
                controls::serve(&mut self.bus, Profile::Irq, request).map_err(|e| self.error(e))
            }
            Operation::IrqEvent => Ok(core::mem::take(&mut self.irq_event)),
            Operation::IrqRearm => {
                if !self.irq_outstanding || self.pending_irqs() & (1 << 3) != 0 {
                    return Err(Error::Busy);
                }
                sys::irq_ack(self.irq.ok_or(Error::NotSupported)?)?;
                self.irq_outstanding = false;
                Ok(0)
            }
            Operation::MotorOff => {
                if self.pulse.is_some() {
                    return Err(Error::Busy);
                }
                self.journal.touch(MOTOR);
                self.motor_off().map(|_| 0)
            }
            Operation::Bootloader => unreachable!("reset checks the requester"),
            Operation::Pulse(..) => unreachable!("pulse carries a deferred reply"),
        }
    }

    fn bootloader(&mut self, reply: &Reply, deadline: u64) -> Result<u64, Error> {
        self.finish_pulse();
        if self.retained {
            return Err(Error::Busy);
        }
        // The kernel sends us a reply end with READ as well as WRITE. Nothing is ever
        // sent to it. A closed peer or insufficient remaining time cancels the request.
        match sys::channel_read(reply.0, &mut [], &mut [], 0) {
            Err(Error::ShouldWait | Error::TimedOut) => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(Error::InvalidArgs),
        }
        if sys::after_ms(10) >= deadline {
            return Err(Error::TimedOut);
        }
        // A restart is coming: a charge watchdog left armed would bite through it (policy::ChargeGuard).
        if self.charge.armed() {
            self.charge_safe("restart to the bootloader");
        }
        let (before, after) = controls::reboot_reason(&mut self.bus, controls::REASON_BOOTLOADER)
            .map_err(|e| self.error(e))?;
        println!("spmid: bootloader PON spare {before:#04x} -> {after:#04x}");
        Ok(0)
    }

    fn request(&mut self, client: Client, request: pmic::Request, reply: Reply) {
        match client.decode(request, sys::clock()) {
            Ok(op) if !self.retained => match op {
                Operation::Pulse(sample, ms) => {
                    self.start_pulse(reply, request.deadline, sample, ms)
                }
                Operation::Bootloader => reply.send(self.bootloader(&reply, request.deadline)),
                _ => {
                    let result = self.dispatch(op);
                    if client == Client::Battery {
                        self.charge.note(&op, result.is_ok(), sys::clock());
                    }
                    reply.send(result)
                }
            },
            Ok(Operation::LastFailure) => reply.send(Ok(self.last_failure)),
            Ok(_) => reply.send(Err(Error::Busy)),
            Err(e) => reply.send(Err(e)),
        }
    }

    fn clean_actuators(&mut self) -> bool {
        if self.retained || (self.journal.touched(MOTOR) && self.motor_off().is_err()) {
            return false;
        }
        for i in 0..controls::IRQ_SOURCES.len() {
            let bit = key_bit(i);
            if self.journal.touched(bit) {
                if let Err(e) = controls::irq_disarm(&mut self.bus, i) {
                    self.error(e);
                    self.retain("key IRQ disarm could not be confirmed");
                    return false;
                }
                self.journal.clear(bit);
            }
        }
        true
    }

    /// The charge guard: zero current, then the inherited watchdog, each read back (policy::ChargeGuard).
    fn charge_safe(&mut self, why: &str) {
        let mut done = true;
        for (address, value) in policy::GUARD_WRITES {
            let wrote = self.bus.write(2, address, &[value]);
            let mut back = [0u8; 1];
            let read = self.bus.read(2, address, &mut back);
            if wrote.is_err() || read.is_err() || back[0] != value {
                done = false;
                break;
            }
        }
        println!("spmid: charge guard ({why}): zeroed and watchdog restored: {done}");
        if done {
            self.charge.disarmed();
        }
    }

    fn stop(&mut self) -> bool {
        if self.charge.armed() && !self.retained {
            self.charge_safe("spmid stopping");
        }
        self.finish_pulse();
        let clean = self.clean_actuators();
        if let Some(irq) = self.irq.take() {
            let _ = sys::close(irq);
        }
        clean
    }
}

fn pack(r: VibraReport) -> u64 {
    u64::from(r.status) | u64::from(r.enable) << 8 | u64::from(r.play) << 16
}

fn run(boot: Handle) -> i32 {
    match serve(boot) {
        Ok(()) => 0,
        Err(e) => {
            println!("spmid: {e:?}");
            1
        }
    }
}

fn serve(bootstrap: Handle) -> Result<(), Error> {
    let boot = Bootstrap::read(bootstrap)?;
    let mut service = Service::from(&boot);
    let channels = CLIENTS.map(|(client, name)| (client, boot.handle(name)));
    let key_irq = channels
        .iter()
        .any(|&(client, ch)| client == Client::KeyIrq && ch.is_some());
    let notify = sys::notify_create()?;
    let mut listen = channels;
    for (_, ch) in &listen {
        if let Some(ch) = ch {
            sys::channel_bind(*ch, notify, 1)?;
        }
    }
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, 1)?;
    }
    let clean = service.handoff().is_some_and(|handoff| {
        for &handle in &handoff.handles {
            let _ = sys::close(handle);
        }
        handoff.bytes == CLEAN && handoff.handles.is_empty()
    });
    let mut owner = Owner::start(&boot, notify, key_irq)?;
    if service.start() > 1 && !owner.retained {
        let path = if clean {
            "clean handoff"
        } else {
            "verified device cleanup"
        };
        println!(
            "spmid: run {} reacquired SPMI custody ({path})",
            service.start()
        );
    }

    let mut bytes = vec![0; abi::MSG_BYTES];
    let mut handles = [Handle(0); abi::MSG_HANDLES];
    let mut wake = 0;
    loop {
        if service.stop_requested() {
            if owner.stop() {
                service.stopped(CLEAN, &[])?;
            }
            return Ok(());
        }
        if wake & IRQ != 0 {
            owner.irq_arrived();
        }
        if owner
            .pulse
            .as_ref()
            .is_some_and(|pulse| sys::clock() >= pulse.end)
        {
            owner.finish_pulse();
        }
        // One request per endpoint per pass, with reset first. Flooding a client cannot starve a pulse stop.
        let mut progress = false;
        for (client, ch) in &mut listen {
            let Some(endpoint) = *ch else { continue };
            match sys::channel_read(endpoint, &mut bytes, &mut handles, 0) {
                Ok((n, 1)) => {
                    progress = true;
                    let reply = Reply(handles[0]);
                    match pmic::Request::decode(&bytes[..n]) {
                        Ok(request) => owner.request(*client, request, reply),
                        Err(e) => reply.send(Err(e)),
                    }
                }
                Ok((_, count)) => {
                    progress = true;
                    for handle in &handles[..count] {
                        let _ = sys::close(*handle);
                    }
                }
                Err(Error::PeerClosed) => *ch = None,
                Err(Error::ShouldWait | Error::TimedOut) => {}
                Err(e) => return Err(e),
            }
        }
        if owner.charge.due(sys::clock()) && !owner.retained {
            owner.charge_safe("the battery client went quiet with the watchdog armed");
        }
        let next = owner.pulse.as_ref().map_or(abi::FOREVER, |pulse| pulse.end);
        let next = owner.charge.deadline().map_or(next, |at| next.min(at));
        wake = sys::notify_wait(notify, if progress { 0 } else { next }).unwrap_or(0);
    }
}
