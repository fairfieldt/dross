// SPDX-License-Identifier: GPL-2.0-or-later
//! Sole SMC owner, using Asahi Linux Contributors' protocol (m1n1 cf37927d).
//! Separate scoped endpoints expose MTP resets, optional power snapshots and
//! the private J413 radio group. None permits arbitrary SMC keys or registers.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_rtkit::Rtkit;
use apple_smc::{lid, notify, radio, restart};
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
mod battery;
fn sleep(ms: u64) {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
}
fn mapping(b: &Bootstrap, name: &str) -> u64 {
    let base = b.value_u64(&alloc::format!("{name}-base")).unwrap();
    let size = b.value_u64(&alloc::format!("{name}-size")).unwrap();
    let memory =
        sys::mem_physical(b.handle(name).unwrap(), base, size).expect("SMC register authority");
    sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).expect("SMC register mapping")
}
struct Smc {
    rt: Rtkit,
    shared: u64,
    id: u8,
    radio_metadata_reported: bool,
    lid_metadata_reported: bool,
    radio_clock: apple_rtkit::checked::Clock,
    /// Notifications that arrived during any transaction, for the main loop.
    notifications: Vec<u64>,
    /// The PMIC's SPMI controller, mapped when the owner has its `spmi` grant; zero otherwise.
    spmi: u64,
}
/// PMIC on the nub SPMI bus (t8112.dtsi pmic@e) and its cells used by Linux's macsmc-reboot.
const PMU_SID: u32 = 0xe;
const PMU_BOOT_STAGE: u32 = 0xf701;
const PMU_SHUTDOWN_FLAG: (u32, u8) = (0xf70f, 1 << 3);
impl Smc {
    /// One SPMI extended-long command (Linux spmi-apple-controller.c): command word, data words, then a
    /// status word and replies once the RX FIFO is not empty (STATUS bit 24 clear).
    fn spmi(&mut self, opcode: u32, address: u32, write: Option<u8>, deadline: u64) -> Option<u8> {
        if self.spmi == 0 {
            return None;
        }
        io::write32(self.spmi + 4, opcode | PMU_SID << 8 | address << 16 | 1 << 15);
        if let Some(value) = write {
            io::write32(self.spmi + 4, value as u32);
        }
        while io::read32(self.spmi) & (1 << 24) != 0 {
            if sys::clock() >= deadline {
                return None;
            }
            core::hint::spin_loop();
        }
        let _status = io::read32(self.spmi + 8);
        Some(if write.is_some() { 0 } else { io::read32(self.spmi + 8) as u8 })
    }
}
impl Smc {
    /// Keeps a notification for the main loop; true if `message` was one.
    fn note(&mut self, message: u64) -> bool {
        if !notify::is_notification(message) {
            return false;
        }
        if self.notifications.len() < 64 {
            self.notifications.push(message);
        }
        true
    }
    fn receive(&mut self) -> u64 {
        let until = sys::after_ms(1000);
        loop {
            self.rt.work();
            if let Some((ep, msg)) = self.rt.receive() {
                assert_eq!(ep, 0x20, "SMC endpoint");
                if !self.note(msg) {
                    return msg;
                }
            }
            assert!(sys::clock() < until, "SMC response timeout");
            sleep(1);
        }
    }
    fn retain_radio_fault(&mut self, reason: &str) -> ! {
        // The runtime panic handler exits the process. Do not use it for an
        // uncertain radio transaction, or execute any further SMC command.
        sys::log(reason);
        loop {
            sleep(1000);
        }
    }
    fn radio_now(&mut self) -> u64 {
        match self.radio_clock.observe(sys::clock()) {
            Ok(now) => now,
            Err(_) => self
                .retain_radio_fault("SMC: radio clock regressed; raw owner retained until reset"),
        }
    }
    fn radio_check(&mut self, deadline: u64) {
        if self.radio_clock.check(sys::clock(), deadline).is_err() {
            self.retain_radio_fault(
                "SMC: radio clock/deadline failure; raw owner retained until reset",
            );
        }
    }
    fn radio_transport_fault(&mut self, error: apple_rtkit::checked::Error) -> ! {
        use apple_rtkit::checked::Fault;
        // Custody failure must not allocate/format or enter the exiting panic
        // handler, including a partially published mailbox message.
        let reason = match (error.fault, error.may_have_published) {
            (Fault::Clock, false) => {
                "SMC: checked radio clock fault; raw owner retained until reset"
            }
            (Fault::Clock, true) => {
                "SMC: checked radio clock fault after possible TX; raw owner retained until reset"
            }
            (Fault::Deadline, false) => {
                "SMC: checked radio deadline; raw owner retained until reset"
            }
            (Fault::Deadline, true) => {
                "SMC: checked radio deadline after possible TX; raw owner retained until reset"
            }
            (Fault::UnexpectedMessage, false) => {
                "SMC: unexpected radio RTKit traffic; raw owner retained until reset"
            }
            (Fault::UnexpectedMessage, true) => {
                "SMC: unexpected radio RTKit traffic after possible TX; raw owner retained until reset"
            }
        };
        self.retain_radio_fault(reason)
    }
    fn radio_receive(&mut self, until: u64) -> u64 {
        loop {
            self.radio_check(until);
            if let Err(error) = self.rt.work_checked(&mut self.radio_clock, until) {
                self.radio_transport_fault(error);
            }
            if let Some((ep, message)) = self.rt.receive() {
                self.radio_check(until);
                if ep != 0x20 {
                    self.retain_radio_fault(
                        "SMC: radio unexpected endpoint; raw owner retained until reset",
                    );
                }
                if !self.note(message) {
                    return message;
                }
            }
            sleep(1);
        }
    }
    fn command(&mut self, argument: u32, operation: u8, length: u16) -> Result<u64, u8> {
        self.id = self.id.wrapping_add(1) & 15;
        self.rt.send(
            0x20,
            ((argument as u64) << 32)
                | ((length as u64) << 16)
                | ((self.id as u64) << 12)
                | operation as u64,
        );
        let reply = self.receive();
        assert_eq!(
            (reply >> 12) & 15,
            self.id as u64,
            "SMC transaction identity"
        );
        if reply & 255 != 0 {
            Err(reply as u8)
        } else {
            Ok(reply)
        }
    }
    fn read32(&mut self, key: [u8; 4]) -> Option<u32> {
        self.command(u32::from_be_bytes(key), 0x10, 4)
            .ok()
            .map(|r| (r >> 32) as u32)
    }
    fn write_gpio(&mut self, pin: u8, value: u32) {
        assert!(matches!(pin, 8 | 24));
        let key = if pin == 8 { *b"gP08" } else { *b"gP18" };
        io::write32(self.shared, value);
        io::device_fence();
        self.command(u32::from_be_bytes(key), 0x11, 4)
            .expect("SMC GPIO write rejected");
    }
    /// The key at `index` if it is a 4-byte float whose name starts with `T` (a temperature) or `P` (a power rail).
    fn float_key(&mut self, index: u32) -> Option<[u8; 4]> {
        let key = ((self.command(index, 0x12, 0).ok()? >> 32) as u32).to_le_bytes();
        if !matches!(key[0], b'T' | b'P') || !key.iter().all(u8::is_ascii_graphic) {
            return None;
        }
        self.command(u32::from_be_bytes(key), 0x13, 0).ok()?;
        io::device_fence();
        let info: [u8; 5] = core::array::from_fn(|i| io::read8(self.shared + i as u64));
        (info == [4, b'f', b'l', b't', b' ']).then_some(key)
    }
}
impl radio::Source for Smc {
    fn now(&mut self) -> u64 {
        self.radio_now()
    }
    fn transaction(
        &mut self,
        command: radio::Command,
        deadline: u64,
    ) -> Result<radio::Completion, radio::Fault> {
        self.radio_check(deadline);
        let payload = command
            .payload()
            .map(|bytes| (self.shared, u32::from_le_bytes(bytes)));
        self.id = self.id.wrapping_add(1) & 15;
        let Some(message) = command.message(self.id) else {
            self.retain_radio_fault(
                "SMC: invalid fixed radio command; raw owner retained until reset",
            );
        };
        if let Err(error) =
            self.rt
                .send_checked(0x20, message, payload, &mut self.radio_clock, deadline)
        {
            self.radio_transport_fault(error);
        }
        // An unconsumed/mismatched reply cannot be followed by a new MTP,
        // battery or thermal command. Explicitly retain the raw owner rather
        // than entering the runtime panic/exit path or retrying the radio.
        let until = deadline.min(self.radio_now().saturating_add(1_000_000_000));
        let reply = self.radio_receive(until);
        if (reply >> 12) & 15 != self.id as u64 {
            self.retain_radio_fault("SMC: radio identity mismatch; raw owner retained until reset");
        }
        let metadata = if command.action() == radio::Action::Metadata && reply & 255 == 0 {
            self.radio_check(deadline);
            io::device_fence();
            let info: [u8; 6] = core::array::from_fn(|i| io::read8(self.shared + i as u64));
            self.radio_check(deadline);
            if !self.radio_metadata_reported {
                println!(
                    "SMC radio: gP0d metadata raw={info:02x?} size={} type={:02x?} flags={:#04x}",
                    info[0],
                    &info[1..5],
                    info[5]
                );
                self.radio_metadata_reported = true;
            }
            Some(info)
        } else {
            if command.action() == radio::Action::Metadata && !self.radio_metadata_reported {
                println!(
                    "SMC radio: gP0d metadata unavailable firmware={:#04x}",
                    reply & 255
                );
                self.radio_metadata_reported = true;
            }
            None
        };
        self.radio_check(deadline);
        command.decode(self.id, reply, metadata)
    }
}
impl lid::Source for Smc {
    fn now(&mut self) -> u64 {
        self.radio_now()
    }
    fn transaction(
        &mut self,
        command: lid::Command,
        deadline: u64,
    ) -> Result<lid::Completion, lid::Fault> {
        self.radio_check(deadline);
        self.id = self.id.wrapping_add(1) & 15;
        let Some(message) = command.message(self.id) else {
            self.retain_radio_fault("SMC: invalid fixed lid command; owner retained until reset");
        };
        if let Err(error) =
            self.rt
                .send_checked(0x20, message, None, &mut self.radio_clock, deadline)
        {
            self.radio_transport_fault(error);
        }
        let until = deadline.min(self.radio_now().saturating_add(1_000_000_000));
        let reply = loop {
            self.radio_check(until);
            if let Err(error) = self.rt.work_checked(&mut self.radio_clock, until) {
                self.radio_transport_fault(error);
            }
            if let Some((ep, message)) = self.rt.receive() {
                self.radio_check(until);
                if ep != 0x20 {
                    self.retain_radio_fault(
                        "SMC: lid unexpected endpoint; owner retained until reset",
                    );
                }
                // A notification is separate from a fixed-key reply. The query
                // state comes only from READ_KEY; until is unchanged.
                if self.note(message) {
                    continue;
                }
                break message;
            }
            sleep(1);
        };
        if (reply >> 12) & 15 != self.id as u64 {
            self.retain_radio_fault("SMC: lid identity mismatch; owner retained until reset");
        }
        let metadata = if command.action() == lid::Action::Metadata && reply & 255 == 0 {
            self.radio_check(deadline);
            io::device_fence();
            let info: [u8; 6] = core::array::from_fn(|i| io::read8(self.shared + i as u64));
            self.radio_check(deadline);
            if !self.lid_metadata_reported {
                println!("SMC lid: MSLD metadata raw={info:02x?}");
                self.lid_metadata_reported = true;
            }
            Some(info)
        } else {
            None
        };
        self.radio_check(deadline);
        command.decode(self.id, reply, metadata)
    }
}
impl restart::Source for Smc {
    fn pmu(&mut self, power_off: bool, deadline: u64) -> Result<(), restart::Fault> {
        // Linux's apple_smc_enter_atomic turns notifications off before the final command.
        io::write8(self.shared, 0);
        io::device_fence();
        let quiet = self.command(u32::from_be_bytes(*b"NTAP"), 0x11, 1).is_ok();
        powerd::restart::receipt(format_args!("SMC restart: notifications off {quiet}"));
        if self.spmi == 0 {
            powerd::restart::receipt(format_args!("SMC restart: no PMU route; boot stage and shutdown flag unchanged"));
            return Ok(());
        }
        let (flag, bit) = PMU_SHUTDOWN_FLAG;
        let stage = self.spmi(0x30, PMU_BOOT_STAGE, Some(0), deadline);
        let old = self.spmi(0x38, flag, None, deadline).ok_or(restart::Fault::Deadline)?;
        let new = if power_off { old | bit } else { old & !bit };
        let written = self.spmi(0x30, flag, Some(new), deadline);
        let check = self.spmi(0x38, flag, None, deadline);
        powerd::restart::receipt(format_args!(
            "SMC restart: PMU boot stage {} flag {old:#04x}->{new:#04x} read back {check:?}",
            if stage.is_some() { "0" } else { "unwritten" }
        ));
        (stage.is_some() && written.is_some() && check == Some(new)).then_some(()).ok_or(restart::Fault::Deadline)
    }
    fn now(&mut self) -> u64 {
        self.radio_now()
    }
    fn transaction(
        &mut self,
        command: restart::Command,
        deadline: u64,
    ) -> Result<restart::Completion, restart::Fault> {
        self.radio_check(deadline);
        self.id = self.id.wrapping_add(1) & 15;
        let Some(message) = command.message(self.id) else {
            self.retain_radio_fault("SMC: invalid fixed restart command; raw owner retained");
        };
        let payload = command
            .payload()
            .map(|b| (self.shared, u32::from_le_bytes(b)));
        // These are queued log receipts, not a delivery fence or reset proof.
        // Keep the same absolute deadline through logging and transport.
        powerd::restart::receipt(format_args!("SMC restart: {:?} attempt id={} message={message:#018x}", command.action(), self.id));
        self.radio_check(deadline);
        if let Err(error) =
            self.rt
                .send_checked(0x20, message, payload, &mut self.radio_clock, deadline)
        {
            self.radio_transport_fault(error);
        }
        powerd::restart::receipt(format_args!("SMC restart: {:?} mailbox posted id={}", command.action(), self.id));
        let reply = loop {
            self.radio_check(deadline);
            if let Err(error) = self.rt.work_checked(&mut self.radio_clock, deadline) {
                self.radio_transport_fault(error);
            }
            if let Some((ep, message)) = self.rt.receive() {
                self.radio_check(deadline);
                if ep != 0x20 {
                    self.retain_radio_fault("SMC: restart unexpected endpoint; raw owner retained");
                }
                if self.note(message) {
                    continue;
                }
                break message;
            }
            sleep(1);
        };
        if (reply >> 12) & 15 != self.id as u64 {
            self.retain_radio_fault("SMC: restart correlation failure; raw owner retained");
        }
        powerd::restart::receipt(format_args!("SMC restart: {:?} response id={} raw={reply:#018x}", command.action(), self.id));
        let metadata = if command.action() == restart::Action::Metadata && reply & 255 == 0 {
            self.radio_check(deadline);
            io::device_fence();
            let info = core::array::from_fn(|i| io::read8(self.shared + i as u64));
            self.radio_check(deadline);
            powerd::restart::receipt(format_args!("SMC restart: MBSE metadata raw={info:02x?}"));
            Some(info)
        } else {
            None
        };
        self.radio_check(deadline);
        let result = command.decode(self.id, reply, metadata);
        powerd::restart::receipt(format_args!("SMC restart: {:?} decoded={result:?}", command.action()));
        self.radio_check(deadline);
        result
    }
}
/// Stops for a restart: the SMC keeps running, and the next run takes it over from this handoff.
fn hand_over(service: &dross_rt::service::Service, smc: &Smc, sram: u64, sram_base: u64) -> i32 {
    let Some(words) = smc.rt.resumable() else {
        println!("SMC: stopping without a handoff (owner-allocated buffers)");
        return 0;
    };
    let mut w = dross_rt::service::Writer::default();
    w.u64(smc.shared - sram + sram_base).u64(smc.id as u64).u64(words.len() as u64);
    for word in words {
        w.u64(word);
    }
    match service.stopped(&w.bytes, &w.handles) {
        Ok(()) => println!("SMC: stopping for a restart; the SMC keeps running"),
        Err(error) => println!("SMC: stopping; handoff refused {error:?}"),
    }
    0
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("SMC bootstrap");
    let mailbox = mapping(&b, "mailbox");
    let sram = mapping(&b, "sram");
    let region = (
        b.value_u64("sram-base").unwrap(),
        b.value_u64("sram-size").unwrap(),
    );
    let mut smc = Smc {
        rt: Rtkit::new(mailbox, None, region),
        shared: 0,
        id: 0,
        radio_metadata_reported: false,
        lid_metadata_reported: false,
        radio_clock: apple_rtkit::checked::Clock::new(),
        notifications: Vec::new(),
        spmi: 0,
    };
    if b.handle("spmi").is_some() {
        smc.spmi = mapping(&b, "spmi");
    }
    // Under an init `service` line (DRIVER-RESTART.md) a restart takes over the SMC the previous
    // run woke: iBoot's firmware keeps running and its endpoint is never started twice.
    let mut service = dross_rt::service::Service::from(&b);
    let resumed = service.handoff().and_then(|handoff| {
        let mut r = dross_rt::service::Reader::new(&handoff);
        let (address, id, n) = (r.u64()?, r.u64()?, r.u64()?);
        let words = (0..n).map(|_| r.u64()).collect::<Option<Vec<u64>>>()?;
        let rt = Rtkit::resume(mailbox, region, &words)?;
        r.done().then_some((rt, address, u8::try_from(id).ok()?))
    });
    let address = if let Some((rt, address, id)) = resumed {
        smc.rt = rt;
        smc.id = id;
        println!("SMC: run {} continues with the running SMC", service.start());
        address
    } else {
        if service.start() > 1 {
            println!("SMC: run {} has no handoff; waking the SMC again", service.start());
        }
        smc.rt.send(0, (6 << 52) | 0x220);
        let until = sys::after_ms(5000);
        while smc.rt.ap != 0x20 || smc.rt.iop != 0x20 {
            smc.rt.work();
            assert!(sys::clock() < until, "SMC RTKit wake timeout");
            sleep(1);
        }
        smc.rt.send(0, (5 << 52) | (0x20 << 32) | 2);
        smc.rt.send(0x20, 0x17);
        smc.receive()
    };
    assert!(
        address >= region.0
            && address
                .checked_add(4096)
                .is_some_and(|end| end <= region.0 + region.1),
        "SMC shared memory outside firmware SRAM"
    );
    smc.shared = sram + address - region.0;
    if cfg!(feature = "restart-now") {
        // Takes over the running SMC (the handoff above) and restarts at once, without the session's
        // unmount: the way back for a machine whose session end is stuck (aarch64/apple/remote-restart.py).
        println!("SMC: remote restart build; restarting the machine now");
        let request = powerd::restart::Request { epoch: 1, deadline: sys::after_ms(1500), drained: false };
        let status = restart::Engine::new().run_kind(&mut smc, request, restart::Kind::Restart);
        println!("SMC: remote restart {status:?}");
        loop {
            sleep(1000);
        }
    }
    println!("SMC GPIO service ready, shared SRAM {address:#x}");
    // Read-only discovery and telemetry stay within this owner.
    let count = smc
        .read32(*b"#KEY")
        .map(u32::swap_bytes)
        .filter(|&n| n <= 8192)
        .unwrap_or(0);
    let mut index = 0;
    let mut temperatures = Vec::new();
    // Power rails (`P` keys, watts): every one read once a minute and logged, to show where idle power goes.
    let mut rails: Vec<[u8; 4]> = Vec::new();
    let mut rail_values: Vec<f32> = Vec::new();
    let mut rail_index = 0;
    let mut rails_at = 0;
    let mut sample_at = 0;
    let mut temperature_index = 0;
    let mut hottest: Option<([u8; 4], f32)> = None;
    let mut valid_temperatures = 0;
    let mut power = b.handle("power");
    let mut restart = b.handle("restart").and_then(|channel| {
        if !restart::profile_matches(b.value_u64("chip"), b.value("board")) {
            let _ = sys::close(channel);
            return None;
        }
        match restart::Service::new(channel) {
            Ok(service) => Some(service),
            Err(_) => {
                let _ = sys::close(channel);
                None
            }
        }
    });
    let mut battery_sampler = powerd::smc::Sampler::new();
    let mut radio = b.handle("radio").and_then(|channel| {
        if !radio::profile_matches(
            b.value_u64("chip"),
            b.value("board"),
            b.value("radio-profile"),
        ) {
            let _ = sys::close(channel);
            println!("SMC: radio profile unavailable; MTP and battery retained");
            return None;
        }
        match radio::Service::new(channel) {
            Ok(service) => Some(service),
            Err(error) => {
                let _ = sys::close(channel);
                println!("SMC: radio endpoint unavailable {error:?}; MTP and battery retained");
                None
            }
        }
    });
    let mut lid = b.handle("lid").and_then(|channel| {
        if !lid::profile_matches(b.value_u64("chip"), b.value("board")) {
            let _ = sys::close(channel);
            println!("SMC: lid profile unavailable; existing owners retained");
            return None;
        }
        match lid::Service::new(channel) {
            Ok(service) => Some(service),
            Err(_) => {
                let _ = sys::close(channel);
                None
            }
        }
    });
    // Power button and lid events for powerd. Linux's macsmc.c enables
    // notifications with NTAP=1 at probe; without this route they stay off.
    let events = b.handle("events").filter(|_| {
        io::write8(smc.shared, 1);
        io::device_fence();
        let enabled = smc.command(u32::from_be_bytes(*b"NTAP"), 0x11, 1);
        println!("SMC: notifications {}", if enabled.is_ok() { "enabled" } else { "refused" });
        enabled.is_ok()
    });
    let mut lid_last_turn = false;
    // Total system power (PSTR, watts, as Linux's macsmc-hwmon lists it): one
    // read a second, summarized every 30 s.
    let mut power_at = 0;
    let mut power_samples: (u32, f32, f32, f32) = (0, 0.0, f32::MAX, 0.0);
    println!("SMC: {count} keys available for read-only temperature discovery");
    // Init waits for `ready` once, at boot; a restart does not announce again.
    if let Some(ready) = b.handle("ready").filter(|_| service.start() <= 1) {
        sys::channel_write(ready, b"ready", &[]).unwrap();
    }
    let mut gpio = Some(b.handle("gpio").expect("scoped MTP reset channel"));
    loop {
        smc.rt.work();
        while let Some((ep, message)) = smc.rt.receive() {
            if ep != 0x20 || !smc.note(message) {
                println!("SMC: unexpected message {message:#018x} on endpoint {ep:#x} outside a command");
            }
        }
        for message in core::mem::take(&mut smc.notifications) {
            match notify::decode(message) {
                Some(event) => {
                    println!("SMC: {event:?}");
                    if let Some(channel) = events {
                        let _ = sys::channel_write(channel, &event.encode(), &[]);
                    }
                }
                None => println!("SMC: notification {:#010x}", message >> 32),
            }
        }
        // Between turns no SMC command is in flight, and events already read went to powerd above.
        if service.stop_requested() {
            return hand_over(&service, &smc, sram, region.0);
        }
        if let Some(restart)=&mut restart {
            restart.step(&mut smc);
            if restart.consumed() {smc.retain_radio_fault("SMC: terminal restart consumed; raw owner retained, no further SMC commands");}
        }
        let mut mtp_reset = false;
        let mut bytes = [0u8; 16];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        if let Some(channel) = gpio {
            match sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(20)) {
                Ok((length, count)) => {
                    for handle in &handles[..count] {
                        let _ = sys::close(*handle);
                    }
                    let result = if count == 0 && length == 1 && matches!(bytes[0], 8 | 24) {
                        mtp_reset = true;
                        smc.write_gpio(bytes[0], 0x10001);
                        sleep(10);
                        smc.write_gpio(bytes[0], 0x10000);
                        0i32
                    } else {
                        -13
                    };
                    if sys::channel_write(channel, &result.to_le_bytes(), &[]).is_err() {
                        let _ = sys::close(channel);
                        gpio = None;
                    }
                }
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
                Err(_) => {
                    let _ = sys::close(channel);
                    gpio = None;
                }
            }
        } else {
            sleep(20);
        }
        // A closed telemetry, radio or GPIO peer never releases this raw owner.
        battery::serve(&mut power, &battery_sampler);
        // One bounded radio transaction per turn; it never interleaves with
        // the unchanged two-command MTP pulse or another telemetry command.
        if !mtp_reset && radio.as_mut().is_some_and(|service| service.step(&mut smc)) {
            continue;
        }
        // Public lid reads cannot monopolize the owner: at most one checked
        // transaction every other turn, with MTP and existing radio priority.
        if !mtp_reset
            && !lid_last_turn
            && lid.as_mut().is_some_and(|service| service.step(&mut smc))
        {
            lid_last_turn = true;
            continue;
        }
        lid_last_turn = false;
        if !mtp_reset && sys::clock() >= power_at {
            power_at = sys::after_ms(1000);
            if let Some(watts) = smc.read32(*b"PSTR").map(f32::from_bits).filter(|w| w.is_finite() && *w >= 0.0) {
                let (n, sum, low, high) = &mut power_samples;
                *n += 1;
                *sum += watts;
                *low = low.min(watts);
                *high = high.max(watts);
                if *n == 30 {
                    println!("SMC: system power {:.2} W mean, {low:.2}-{high:.2} W over 30 s", *sum / 30.0);
                    power_samples = (0, 0.0, f32::MAX, 0.0);
                }
            }
            continue;
        }
        if power.is_some() {
            battery::sample(&mut smc, &mut battery_sampler);
        }
        // One enumeration step between client requests keeps reset latency bounded during input startup.
        if index < count {
            match smc.float_key(index) {
                Some(key) if key[0] == b'T' => temperatures.push(key),
                Some(key) => rails.push(key),
                None => {}
            }
            index += 1;
            if index == count {
                println!("SMC: {} power rail keys", rails.len());
            }
        } else if !rails.is_empty() && sys::clock() >= rails_at {
            // One rail per turn, like the temperatures; the line goes out once every rail is read.
            let value = smc.read32(rails[rail_index]).map(f32::from_bits).filter(|w| w.is_finite()).unwrap_or(f32::NAN);
            rail_values.push(value);
            rail_index += 1;
            if rail_index == rails.len() {
                // Lines of a dozen or so rails, short enough for the kernel log.
                let mut line = alloc::string::String::from("SMC: rails W");
                for (key, value) in rails.iter().zip(&rail_values) {
                    if value.abs() >= 0.005 {
                        let _ = core::fmt::Write::write_fmt(
                            &mut line,
                            format_args!(" {}={value:.3}", core::str::from_utf8(key).unwrap()),
                        );
                    }
                    if line.len() > 160 {
                        println!("{line}");
                        line = alloc::string::String::from("SMC: rails W");
                    }
                }
                if line.len() > "SMC: rails W".len() {
                    println!("{line}");
                }
                rail_index = 0;
                rail_values.clear();
                rails_at = sys::after_ms(60_000);
            }
        } else if !temperatures.is_empty() && sys::clock() >= sample_at {
            // One sensor per turn also bounds telemetry/reset latency after
            // discovery, instead of monopolizing SMC for the entire scan.
            let key = temperatures[temperature_index];
            if let Some(raw) = smc.read32(key) {
                let value = f32::from_bits(raw);
                if value.is_finite() && value > 0.0 && value < 150.0 {
                    valid_temperatures += 1;
                    if hottest.is_none_or(|(_, old)| value > old) {
                        hottest = Some((key, value));
                    }
                }
            }
            temperature_index += 1;
            if temperature_index == temperatures.len() {
                if let Some((key, value)) = hottest {
                    println!(
                        "SMC: {valid_temperatures} temperature sensors, highest {}={value:.2}",
                        core::str::from_utf8(&key).unwrap()
                    );
                }
                temperature_index = 0;
                valid_temperatures = 0;
                hottest = None;
                sample_at = sys::after_ms(30_000);
            }
        }
    }
}
