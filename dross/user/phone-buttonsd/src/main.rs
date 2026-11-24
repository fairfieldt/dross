// SPDX-License-Identifier: GPL-2.0-only
//! `buttonsd`: the phone's key worker (plan dross/phone/plans/buttons-stage7.md). It polls the power key (PON `0x0810`) and
//! volume keys (PM8998 GPIO5 and GPIO6) every 10 ms and watches the alert slider through its TLMM pin interrupts (SPI 240,
//! pins 24, 52 and 126), and sends `qcom_buttons::ipc` records. PMIC reads only. The slider pins' pages are its own (the
//! kernel grants each page whole): it arms, services and disarms their interrupts itself with `qcom_tlmm`, and a
//! restarted buttonsd takes back the pins its predecessor left armed. The logic is `qcom_buttons::worker` and
//! `qcom_tlmm` and is host-tested; this file is the hardware and the channel.
//!
//! With a `keys` channel handle it is the worker of a supervisor that owns the desktop seat: records go to that channel
//! and nothing is printed per event. Without one (`mode selftest`) it is its own supervisor: each record goes through
//! `ipc::Receiver` and the seat key it would send is printed, so a person can check the path on the phone.
//!
//! The session lasts `session-ms` (default 30000, at most 55000) and steps the kernel's finite-boot guard
//! (`QCOM_KEY_WAIT`) every 100 ms, which is what lets a person act inside the probe watchdog's span.
//! With `guard-steps` 0 something else keeps the boot alive (the phone shell's USB session): no steps are taken, which
//! would also collide with that holder's, and the session may be as long as that one, 600000 ms, or with
//! `session-ms` 0 for as long as the phone is up.
//!
//! The phone shell runs it from an init `service` line (dross/DRIVER-RESTART.md): when init asks it to stop, it sends
//! its terminal record, so the seat releases any key it held, disarms the slider pins and exits. Each run starts with a
//! new epoch and a seed record, which the seat takes as a new worker on the same channel. A run that crashes leaves the
//! pins armed; the kernel gives them to the next run, which holds the same grant.
#![no_std]
#![no_main]
use core::fmt::Write;
use dross_rt::{Error, Handle, abi::{io, pmic, vm}, bootstrap::Bootstrap, service::Service, sys};
use qcom_buttons::{
    Edge, Key, Raw,
    ipc::{Output, Payload, Receiver, Record, SliderState},
    worker::{MAX_PER_POLL, Worker},
};
use qcom_pmic::Control;
dross_rt::main!(run);

fn line(args: core::fmt::Arguments<'_>) {
    struct Text {
        bytes: [u8; 160],
        len: usize,
    }
    impl Write for Text {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let n = s.floor_char_boundary(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut text = Text { bytes: [0; 160], len: 0 };
    let _ = text.write_fmt(args);
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("buttonsd: text"));
}
macro_rules! out { ($($a:tt)*) => { line(format_args!($($a)*)) }; }

const PINS: [u64; 4] = [24, 52, 124, 126];
/// Indices in `PINS` of the slider pins, whose interrupts are armed: TLMM 24, 52, 126.
const SLIDER: [usize; 3] = [0, 1, 3];
const POLL_MS: u64 = 10;
const STEP_EVERY_MS: u32 = 100;

struct Hw {
    pmic: Control,
    pages: [u64; 4],
}
impl Hw {
    fn raw(&mut self) -> Result<Raw, Error> {
        let deadline = sys::after_ms(50);
        let read = |flat| self.pmic.call_until(pmic::READ, flat, 1, deadline).map(|value| value as u8);
        Ok(Raw { pon_status: read(0x0810)?, gpio_vol_down: read(0xc410)?, gpio_vol_up: read(0xc510)? })
    }
    /// Levels of TLMM 126, 52, 24 (true = high).
    fn pins(&self) -> (bool, bool, bool) {
        let level = |i: usize| unsafe { core::ptr::read_volatile((self.pages[i] + 4) as *const u32) } & 1 != 0;
        (level(3), level(1), level(0))
    }
}

/// A mapped pin page.
struct Pin(u64);
impl qcom_tlmm::PinPage for Pin {
    fn read(&mut self, register: u64) -> u32 {
        io::device_fence();
        // SAFETY: a device mapping of the whole page, kept until exit; the registers are 32-bit words inside it.
        let value = unsafe { core::ptr::read_volatile((self.0 + register) as *const u32) };
        io::device_fence();
        value
    }
    fn write(&mut self, register: u64, value: u32) {
        // SAFETY: as in `read`.
        unsafe { core::ptr::write_volatile((self.0 + register) as *mut u32, value) };
        io::device_fence();
    }
}

/// Slider interrupt custody: one notification bound to the TLMM summary interrupt and the three slider pins armed.
struct Irq {
    pins: [Pin; 3],
    notify: Handle,
    bound: Handle,
    wakes: u32,
    masked: bool,
}
fn irq_setup(boot: &Bootstrap, pages: &[u64; 4]) -> Option<Irq> {
    let tlmm = boot.handle("resource/qcom-tlmm-irq")?;
    let notify = sys::notify_create().ok()?;
    let bound = sys::irq_bind(tlmm, 240, notify, 1, 0).map_err(|e| out!("buttonsd: ERR bind 240 {e:?}")).ok()?;
    let mut pins = SLIDER.map(|i| Pin(pages[i]));
    for done in 0..pins.len() {
        match qcom_tlmm::arm(&mut pins[done]) {
            Ok(qcom_tlmm::Armed::Fresh) => {}
            Ok(qcom_tlmm::Armed::Again) => out!("buttonsd: gpio{} taken back from an earlier run", PINS[SLIDER[done]]),
            Err(e) => {
                out!("buttonsd: ERR arm gpio{} {e:?}", PINS[SLIDER[done]]);
                for undo in pins.iter_mut().take(done) {
                    let _ = qcom_tlmm::disarm(undo);
                }
                let _ = sys::close(bound);
                return None;
            }
        }
    }
    Some(Irq { pins, notify, bound, wakes: 0, masked: false })
}
impl Irq {
    /// Wait up to the poll interval; an edge ends the wait early and is serviced (its pin's status cleared).
    fn pause(&mut self, end: u64) {
        match sys::notify_wait(self.notify, end) {
            Ok(bits) if bits & 1 != 0 => {
                self.wakes += 1;
                let serviced = self.pins.iter_mut().fold(0, |n, pin| n + qcom_tlmm::service(pin) as u32);
                if serviced == 0 {
                    // Unexplained: leave the line masked and keep polling, as the plan says.
                    self.masked = true;
                } else {
                    let _ = sys::irq_ack(self.bound);
                }
            }
            _ => {}
        }
        if self.masked {
            while sys::clock() < end {
                sys::yield_now();
            }
        }
    }
    fn finish(mut self) -> (u32, bool) {
        for pin in self.pins.iter_mut() {
            let _ = qcom_tlmm::disarm(pin);
        }
        let _ = sys::close(self.bound);
        (self.wakes, self.masked)
    }
}

fn pause_plain(end: u64) {
    while sys::clock() < end {
        sys::yield_now();
    }
}

fn key_name(usage: u8) -> &'static str {
    Key::ALL.into_iter().find(|k| k.usage() == usage).map_or("?", |k| k.name())
}
fn slider_name(state: SliderState) -> &'static str {
    match state {
        SliderState::Position(p) => p.name(),
        SliderState::Unknown => "unknown",
    }
}

/// What the supervisor does in selftest: counts for the verdict.
#[derive(Default)]
struct Seen {
    press: [u32; 3],
    release: [u32; 3],
    slider_changes: u32,
}

fn send(
    sink: Option<Handle>,
    observer: Option<Handle>,
    rx: &mut Receiver,
    seen: &mut Seen,
    record: Record,
) -> Result<(), Error> {
    let bytes = record.encode().map_err(|_| Error::InvalidArgs)?;
    if let Some(channel) = sink {
        // A full queue is terminal: a dropped key edge would leave the seat's idea of the keys wrong.
        sys::channel_write(channel, &bytes, &[])?;
        if let Some(observer) = observer {
            // A qualification window may close or fall behind. The seat still receives every record.
            let _ = sys::channel_write(observer, &bytes, &[]);
        }
        return Ok(());
    }
    match rx.accept(&bytes, 0) {
        Ok(Output::Key { usage, pressed }) => {
            let i = Key::ALL.into_iter().find(|k| k.usage() == usage).map_or(0, |k| k.index());
            if pressed {
                seen.press[i] += 1;
            } else {
                seen.release[i] += 1;
            }
            out!("seat key {} {} (usage {usage:#04x}, seq {})", key_name(usage), if pressed { "press" } else { "release" }, record.sequence);
        }
        Ok(Output::Slider(state)) => {
            if record.sequence > 1 {
                seen.slider_changes += 1;
            }
            out!("seat slider {} (seq {})", slider_name(state), record.sequence);
        }
        Ok(Output::Terminal { count, .. }) => out!("seat terminal, release {count} keys"),
        Err(f) => {
            out!("buttonsd: receiver refused seq {}: {f:?}", record.sequence);
            return Err(Error::InvalidArgs);
        }
    }
    Ok(())
}

fn run(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            out!("buttonsd: bootstrap {e:?}");
            sys::log_written();
            return 0;
        }
    };
    let service = Service::from(&boot);
    let sink = boot.handle("keys");
    let observer = boot.handle("qualification-events");
    let selftest = sink.is_none();
    let steps = boot.value_u64("guard-steps") != Some(0);
    let session_ms = match boot.value_u64("session-ms") {
        Some(0) if !steps => u64::MAX,
        asked => asked.unwrap_or(30_000).min(if steps { 55_000 } else { 600_000 }),
    };
    let Some(pmic) = boot.handle("spmi-keys") else {
        out!("buttonsd: no PMIC keys endpoint");
        sys::log_written();
        return 1;
    };
    let key_wait = boot.handle("resource/qcom-key-wait");
    if steps && key_wait.is_none() {
        out!("buttonsd: no key wait grant");
        return 1;
    }
    let mut pages = [0u64; 4];
    for (i, pin) in PINS.into_iter().enumerate() {
        let mut name = [0u8; 40];
        let prefix = b"hardware/qcom-tlmm-gpio";
        name[..prefix.len()].copy_from_slice(prefix);
        let mut n = prefix.len();
        for d in [pin / 100, pin / 10 % 10, pin % 10].into_iter().skip_while(|&d| d == 0) {
            name[n] = b'0' + d as u8;
            n += 1;
        }
        match boot.handle(core::str::from_utf8(&name[..n]).unwrap_or("")).map(|h| sys::vm_map(h, 0, 4096, 0, vm::READ | vm::WRITE)) {
            Some(Ok(at)) => pages[i] = at,
            _ => {
                out!("buttonsd: gpio{pin} page unavailable");
                sys::log_written();
                return 1;
            }
        }
    }
    let mut slider_pins = SLIDER.map(|index| Pin(pages[index]));
    let slider_available = match qcom_tlmm::prepare_slider_inputs(&mut slider_pins) {
        Ok(previous) => {
            for (i, &ctl) in previous.iter().enumerate() {
                out!("buttonsd: slider GPIO{} CTL {ctl:#x} -> {:#x}", PINS[SLIDER[i]], ctl & !3);
            }
            true
        }
        Err(e) => {
            out!("buttonsd: slider input configuration refused: {e:?}");
            if selftest {
                out!("buttonsd: DONE FAIL: slider unavailable");
                sys::log_written();
                return 1;
            }
            false
        }
    };
    let mut hw = Hw { pmic: Control(pmic), pages };
    let mut irq = if slider_available { irq_setup(&boot, &pages) } else { None };
    out!("buttonsd: {} session {session_ms} ms, slider interrupts {}, run {}", if selftest { "selftest" } else { "worker" },
        if !slider_available { "unavailable" } else if irq.is_some() { "armed" } else { "off (polling)" }, service.start());
    let start = sys::clock();
    let now_ms = |c: u64| (c.saturating_sub(start) / 1_000_000) as u32;
    let epoch = start | 1;
    let raw = match hw.raw() {
        Ok(raw) => raw,
        Err(e) => {
            out!("buttonsd: initial PMIC sample failed {e:?}");
            if let Some(irq) = irq.take() {
                irq.finish();
            }
            return 1;
        }
    };
    let initial_pins = slider_available.then(|| hw.pins());
    let (mut worker, seed) = Worker::new(epoch, raw, initial_pins, 0, start.max(1));
    let mut rx = Receiver::default();
    let mut seen = Seen::default();
    let mut failed = send(sink, observer, &mut rx, &mut seen, seed).is_err();
    if selftest {
        out!("Press each key, then move the slider");
    }
    let mut since_step = STEP_EVERY_MS;
    let mut stepped = true;
    let mut stopped = false;
    while !failed && sys::clock().saturating_sub(start) / 1_000_000 < session_ms {
        if service.stop_requested() {
            stopped = true;
            break;
        }
        if steps && since_step >= STEP_EVERY_MS {
            since_step = 0;
            if let Err(e) = sys::qcom_key_wait(key_wait.unwrap()) {
                out!("buttonsd: ERR keystep {e:?}");
                stepped = false;
                break;
            }
        }
        let now = sys::clock();
        let mut records = [None; MAX_PER_POLL];
        let raw = match hw.raw() {
            Ok(raw) => raw,
            Err(e) => {
                out!("buttonsd: PMIC sample failed {e:?}");
                failed = true;
                break;
            }
        };
        let pins = slider_available.then(|| hw.pins());
        let n = worker.poll(raw, pins, now_ms(now), now.max(1), &mut records);
        for r in records.into_iter().take(n).flatten() {
            if let (Payload::Slider(state), Some((p126, p52, p24))) = (r.payload, pins) {
                out!("buttonsd: slider {} pins 126={} 52={} 24={}", slider_name(state), p126 as u8, p52 as u8, p24 as u8);
            }
            if send(sink, observer, &mut rx, &mut seen, r).is_err() {
                failed = true;
                break;
            }
        }
        let end = sys::after_ms(POLL_MS);
        match irq.as_mut() {
            Some(i) => i.pause(end),
            None => pause_plain(end),
        }
        since_step += POLL_MS as u32 + 1;
    }
    let terminal = worker.terminal(sys::clock().max(1));
    let terminal_ok = send(sink, observer, &mut rx, &mut seen, terminal).is_ok();
    let (wakes, masked) = irq.take().map_or((0, false), |i| i.finish());
    let ok = !failed && terminal_ok && stepped;
    if selftest {
        out!("buttonsd: keys power {}/{} volup {}/{} voldown {}/{}; slider changes {}; irq wakes {wakes} masked {}",
            seen.press[0], seen.release[0], seen.press[1], seen.release[1], seen.press[2], seen.release[2], seen.slider_changes, masked as u8);
        let all = (0..3).all(|i| seen.press[i] >= 1 && seen.press[i] == seen.release[i]);
        out!("buttonsd: DONE {}", if ok && all && seen.slider_changes >= 2 { "PASS" } else { "FAIL" });
    } else {
        out!("buttonsd: worker {} after {} records, irq wakes {wakes} masked {}", if stopped { "stopped" } else { "ended" },
            worker.sequence(), masked as u8);
    }
    let _ = (Edge::Press, Payload::Terminal);
    sys::log_written();
    if ok { 0 } else { 1 }
}
