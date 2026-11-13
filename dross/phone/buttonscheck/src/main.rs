// SPDX-License-Identifier: GPL-2.0-only
//! Polled keys and alert slider (plan buttons-vibration-led.md stage 3). Reads only: PMIC reads of the power key
//! (PON 0x0810), PM8998 GPIO5/6 levels and four TLMM pin pages through read-only mappings; no PMIC or pin write.
//! Mode `unattended`: one bounded wait with no press. Mode `keys`: a person presses volume down, volume up and
//! power (each under 2 s, up to 15 s per prompt). Mode `slider`: the person moves the slider to top, middle and
//! bottom (15 s per prompt). Each wait steps the kernel's KeyWait guard, which is the only thing allowed to feed
//! the watchdog, and ends at its own deadline.
//! Modes `irq-quiet`, `irq-keys` and `irq-slider` are the same checks with the key and pin interrupts armed: the
//! kernel counts edges per source, and the polled events are compared with them. Always exits 0 so the image reboots.
#![no_std]
#![no_main]
use core::fmt::Write;
use dross_rt::{Error, Handle, abi::{pmic, pmic::control as ctl, vm}, bootstrap::Bootstrap, sys};
use qcom_buttons::{Edge, Key, Keys, Position, Raw, decode_slider};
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
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("buttons: text"));
}
macro_rules! out { ($($a:tt)*) => { line(format_args!($($a)*)) }; }

const PINS: [u64; 4] = [24, 52, 124, 126];
const KEY_WAIT_MS: u32 = 15000;
const RELEASE_MS: u32 = 2000;
const SLIDER_WAIT_MS: u32 = 15000;
const POLL_MS: u64 = 10;
const STEP_EVERY_MS: u32 = 100;

/// Interrupt custody: the control resource, one notification, the two bound interrupts.
struct Irq {
    control: Handle,
    notify: Handle,
    bound: [Handle; 2],
    wakes: [u32; 2],
    masked: [bool; 2],
}
struct Hw {
    irq: Option<Irq>,
    pon: Handle,
    keys: Handle,
    pages: [u64; 4],
    failed: bool,
    start_ms: u64,
}
impl Hw {
    fn now_ms(&self) -> u32 {
        ((sys::clock() / 1_000_000).wrapping_sub(self.start_ms)) as u32
    }
    fn rd(&mut self, h: Handle, flat: u64) -> u8 {
        match sys::pmic(h, pmic::READ, flat, 1) {
            Ok(v) => v as u8,
            Err(e) => {
                if !self.failed {
                    out!("ERR read {flat:05x} {e:?}");
                }
                self.failed = true;
                0xff
            }
        }
    }
    fn raw(&mut self) -> (Raw, u8) {
        let (pon, keys) = (self.pon, self.keys);
        let status = self.rd(pon, 0x0810);
        let down = self.rd(keys, 0xc410);
        let up = self.rd(keys, 0xc510);
        (Raw { pon_status: status, gpio_vol_down: down, gpio_vol_up: up }, status)
    }
    /// Levels of TLMM 126, 52, 24 (true = high).
    fn slider(&self) -> (bool, bool, bool) {
        let level = |i: usize| unsafe { core::ptr::read_volatile((self.pages[i] + 4) as *const u32) } & 1 != 0;
        (level(3), level(1), level(0))
    }
    /// TLMM pin levels in the order 24, 52, 124, 126.
    fn pins(&self) -> [bool; 4] {
        core::array::from_fn(|i| unsafe { core::ptr::read_volatile((self.pages[i] + 4) as *const u32) } & 1 != 0)
    }
    /// A bounded 10 ms pause. With interrupts armed it is a wait on the notification, so an edge ends it early and
    /// is serviced here: the kernel reads the cause, counts and clears it, and the line is unmasked again.
    fn pause(&mut self) {
        let end = sys::after_ms(POLL_MS);
        let Some(irq) = self.irq.as_mut() else {
            while sys::clock() < end {
                sys::yield_now();
            }
            return;
        };
        let bits = match sys::notify_wait(irq.notify, end) {
            Ok(bits) => bits,
            Err(Error::TimedOut) => 0,
            Err(e) => {
                out!("ERR notify {e:?}");
                0
            }
        };
        for which in 0..2usize {
            if bits & (1 << which) == 0 {
                continue;
            }
            irq.wakes[which] += 1;
            let r = sys::pmic_control(irq.control, ctl::IRQ_SERVICE, which as u64, 0).unwrap_or(1 << 31);
            if r & (1 << 31) != 0 {
                // Unexplained: leave the line masked and fall back to polling, as the plan says.
                irq.masked[which] = true;
            } else {
                let _ = sys::irq_ack(irq.bound[which]);
            }
        }
        while sys::clock() < end && irq.masked != [false; 2] && bits == 0 {
            sys::yield_now();
        }
    }
    /// One guarded KeyWait step; false means the kernel refused it, so the wait must end.
    fn step(&mut self) -> bool {
        match sys::pmic(self.pon, pmic::KEY_WAIT_STEP, 0, 0) {
            Ok(_) => true,
            Err(e) => {
                out!("ERR keystep {e:?}");
                self.failed = true;
                false
            }
        }
    }
    fn pon_config(&mut self) -> [u8; 16] {
        let mut c = [0u8; 16];
        let pon = self.pon;
        for (i, off) in (0x40u64..0x4c).chain([0x5a, 0x5b, 0x70, 0x74]).enumerate() {
            c[i] = self.rd(pon, 0x0800 + off);
        }
        c
    }
}

struct Run {
    keys: Keys,
    /// Keys the screen has asked for so far; a press of any other key is stray.
    prompted: [bool; 3],
    satisfied: [bool; 3],
    stray: u32,
    /// Real-time PON bit 1 (RESIN) seen while the key was down.
    resin: [bool; 3],
    resin_any: bool,
    first_raw: [Option<u32>; 3],
    continued: [Option<u32>; 3],
    pin_last: [bool; 4],
    pin_trans: [u32; 4],
}

/// One poll: raw levels, RESIN tracking, debounce, and the events it produced.
fn poll(hw: &mut Hw, run: &mut Run) {
    let now = hw.now_ms();
    let (raw, status) = hw.raw();
    let pins = hw.pins();
    for i in 0..4 {
        if pins[i] != run.pin_last[i] {
            run.pin_trans[i] += 1;
            run.pin_last[i] = pins[i];
        }
    }
    if status & 2 != 0 {
        run.resin_any = true;
    }
    for k in Key::ALL {
        let i = k.index();
        if raw.pressed(k) {
            if run.first_raw[i].is_none() {
                run.first_raw[i] = Some(now);
            }
            if status & 2 != 0 {
                run.resin[i] = true;
            }
        }
    }
    for ev in run.keys.poll(raw, now).into_iter().flatten() {
        let i = ev.key.index();
        match ev.edge {
            Edge::Press if !run.prompted[i] => {
                run.stray += 1;
                out!("stray press {} pon={:02x} g5={:02x} g6={:02x}", ev.key.name(), raw.pon_status, raw.gpio_vol_down, raw.gpio_vol_up);
            }
            Edge::Press => {
                // A press of a prompted key counts whenever it arrives, even after a later prompt was shown.
                run.satisfied[i] = true;
                out!("{} pressed pon={:02x} g5={:02x} g6={:02x}", ev.key.name(), raw.pon_status, raw.gpio_vol_down, raw.gpio_vol_up);
            }
            Edge::Release => run.first_raw[i] = None,
        }
    }
}

/// Poll every 10 ms, stepping the KeyWait guard every 100 ms, until `done` or `limit_ms`.
fn wait(hw: &mut Hw, run: &mut Run, limit_ms: u32, what: &str, done: impl Fn(&Hw, &Run) -> bool) -> bool {
    let began = hw.now_ms();
    let mut since_step = STEP_EVERY_MS;
    while hw.now_ms().wrapping_sub(began) < limit_ms {
        if since_step >= STEP_EVERY_MS {
            since_step = 0;
            if !hw.step() {
                return false;
            }
        }
        poll(hw, run);
        if done(hw, run) {
            return true;
        }
        hw.pause();
        since_step += POLL_MS as u32 + 1;
    }
    out!("timeout: {what}");
    false
}

fn run(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            out!("buttons: bootstrap {e:?}");
            sys::log_written();
            return 0;
        }
    };
    let mode = boot.value("mode").unwrap_or("unattended");
    let (Some(pon), Some(keys)) = (boot.handle("resource/qcom-pmic-pon-read"), boot.handle("resource/qcom-pmic-keys-read")) else {
        out!("buttons: no PMIC grants");
        sys::log_written();
        return 0;
    };
    let mut pages = [0u64; 4];
    for (i, pin) in PINS.into_iter().enumerate() {
        let mut name = [0u8; 40];
        let mut n = 0;
        for part in ["hardware/qcom-tlmm-gpio"] {
            name[n..n + part.len()].copy_from_slice(part.as_bytes());
            n += part.len();
        }
        let digits = [(pin / 100) as u8, (pin / 10 % 10) as u8, (pin % 10) as u8];
        for (k, d) in digits.into_iter().enumerate() {
            if k == 0 && pin < 100 || k == 1 && pin < 10 {
                continue;
            }
            name[n] = b'0' + d;
            n += 1;
        }
        match boot.handle(core::str::from_utf8(&name[..n]).unwrap_or("")).map(|h| sys::vm_map(h, 0, 4096, 0, vm::READ)) {
            Some(Ok(at)) => pages[i] = at,
            _ => {
                out!("buttons: gpio{pin} page unavailable");
                sys::log_written();
                return 0;
            }
        }
    }
    let mut hw = Hw { irq: None, pon, keys, pages, failed: false, start_ms: sys::clock() / 1_000_000 };
    let before = hw.pon_config();
    let irq_mode = mode.starts_with("irq-");
    let mode = if irq_mode { &mode[4..] } else { mode };
    if irq_mode {
        hw.irq = irq_setup(&boot);
        if hw.irq.is_none() {
            hw.failed = true;
        }
    }
    let (first, _) = hw.raw();
    let mut run = Run {
        keys: Keys::new(first, 0), prompted: [false; 3], satisfied: [false; 3], stray: 0, resin: [false; 3], resin_any: false,
        first_raw: [None; 3], continued: [None; 3], pin_last: hw.pins(), pin_trans: [0; 4],
    };
    let (s126, s52, s24) = hw.slider();
    out!("buttons: {mode} start slider 126={} 52={} 24={}: {}", s126 as u8, s52 as u8, s24 as u8,
        decode_slider(s126, s52, s24).map(Position::name).unwrap_or("fault"));
    let mut slider_ok = 0u32;
    match mode {
        "keys" => {
            for key in [Key::VolumeDown, Key::VolumeUp, Key::Power] {
                let i = key.index();
                run.prompted[i] = true;
                if !run.satisfied[i] {
                    out!("Press {}", prompt(key));
                    wait(&mut hw, &mut run, KEY_WAIT_MS, key.name(), |_, r| r.satisfied[i]);
                }
                if run.satisfied[i] {
                    let ms = hw.now_ms().wrapping_sub(run.first_raw[i].unwrap_or(hw.now_ms()));
                    run.continued[i] = Some(ms);
                    out!("continued {} in {ms} ms", key.name());
                    out!("Release");
                    wait(&mut hw, &mut run, RELEASE_MS, "release", |_, r| !r.keys.any_pressed());
                }
            }
            out!("Release all buttons");
            wait(&mut hw, &mut run, RELEASE_MS, "release", |_, r| !r.keys.any_pressed());
        }
        "slider" => {
            for want in [Position::Silent, Position::Vibrate, Position::Ring] {
                out!("Move slider {}", want.name());
                if wait(&mut hw, &mut run, SLIDER_WAIT_MS, want.name(), |h, _| {
                    let (a, b, c) = h.slider();
                    decode_slider(a, b, c) == Ok(want)
                }) {
                    out!("slider {}", want.name());
                    slider_ok += 1;
                }
            }
        }
        "quiet" => {
            // Interrupts armed, nobody touching anything: three seconds with no edge, no stray, no wakeup.
            run.prompted = [true; 3];
            let t0 = hw.now_ms();
            while hw.now_ms() - t0 < 3000 {
                poll(&mut hw, &mut run);
                hw.pause();
            }
            out!("quiet: 3 s");
        }
        _ => {
            // No person: the wait must reach its own deadline with no event.
            run.prompted = [true; 3];
            let t0 = hw.now_ms();
            let hit = wait(&mut hw, &mut run, 3000, "voldown (none expected)", |_, r| r.satisfied[Key::VolumeDown.index()]);
            out!("wait: {} after {} ms", if hit { "unexpected press" } else { "no press, ended at deadline" }, hw.now_ms() - t0);
        }
    }
    let irq_report = irq_finish(&mut hw, &run);
    let after = hw.pon_config();
    let r = &run.keys;
    out!("keys: power {}/{} volup {}/{} voldown {}/{}", r.presses[0], r.releases[0], r.presses[1], r.releases[1], r.presses[2], r.releases[2]);
    if mode == "slider" {
        out!("slider: {slider_ok}/3");
    }
    if mode == "keys" {
        out!("resin bit1 while down: power {} volup {} voldown {}; ever {}", run.resin[0] as u8, run.resin[1] as u8, run.resin[2] as u8, run.resin_any as u8);
    }
    out!("pon config {}", if before == after { "unchanged" } else { "CHANGED" });
    if before != after {
        out!("pon before {before:02x?}");
        out!("pon after  {after:02x?}");
    }
    let irq_ok = irq_report.map_or(true, |r| r);
    let pass = irq_ok && !hw.failed && before == after && run.stray == 0 && match mode {
        "quiet" => run.keys.presses == [0, 0, 0] && run.pin_trans == [0; 4],
        "keys" => run.satisfied == [true; 3] && run.keys.presses == [1, 1, 1] && run.keys.releases == [1, 1, 1],
        "slider" => slider_ok == 3 && run.keys.presses == [0, 0, 0],
        _ => run.keys.presses == [0, 0, 0],
    };
    out!("buttons: DONE {} stray {}", if pass { "PASS" } else { "FAIL" }, run.stray);
    sys::log_written();
    0
}

fn prompt(key: Key) -> &'static str {
    match key {
        Key::VolumeDown => "volume down",
        Key::VolumeUp => "volume up",
        Key::Power => "power",
    }
}

const SOURCE_NAMES: [&str; 7] = ["power", "voldown", "volup", "g24", "g52", "g124", "g126"];

/// Bind both interrupts to one notification, then arm the three PMIC sources and four pins. None of it is left
/// armed on an error.
fn irq_setup(boot: &Bootstrap) -> Option<Irq> {
    let control = boot.handle("resource/qcom-keys-irq-control")?;
    let (spmi, tlmm) = (boot.handle("resource/qcom-spmi-irq")?, boot.handle("resource/qcom-tlmm-irq")?);
    let notify = sys::notify_create().ok()?;
    let b0 = sys::irq_bind(spmi, 513, notify, 1, 0).map_err(|e| out!("ERR bind 513 {e:?}")).ok()?;
    let b1 = sys::irq_bind(tlmm, 240, notify, 2, 0).map_err(|e| out!("ERR bind 240 {e:?}")).ok()?;
    let irq = Irq { control, notify, bound: [b0, b1], wakes: [0; 2], masked: [false; 2] };
    for src in 0..7u64 {
        if let Err(e) = sys::pmic_control(control, ctl::IRQ_ARM, src, 0) {
            let last = sys::pmic(boot.handle("resource/qcom-pmic-pon-read")?, pmic::LAST_FAILURE_OP, 0, 0).unwrap_or(0);
            out!("ERR arm {} {e:?} k{} s{:x}", SOURCE_NAMES[src as usize], last >> 32, last as u32);
            for undo in 0..src {
                let _ = sys::pmic_control(control, ctl::IRQ_DISARM, undo, 0);
            }
            return None;
        }
    }
    Some(irq)
}

/// Disarm everything, drain once, release the interrupts, and print the counts. Returns whether the irq checks
/// passed (no stray, no missed edge, no wake while quiet); None when interrupts were not in use.
fn irq_finish(hw: &mut Hw, run: &Run) -> Option<bool> {
    let _ = hw.irq.as_ref()?;
    // One last service for edges that arrived since the previous wait.
    for _ in 0..3 {
        hw.pause();
    }
    let irq = hw.irq.take()?;
    let mut ok = true;
    let mut edges = [0u32; 7];
    for src in 0..7u64 {
        edges[src as usize] = sys::pmic_control(irq.control, ctl::IRQ_COUNT, src, 0).unwrap_or(u64::MAX) as u32;
    }
    for src in 0..7u64 {
        if sys::pmic_control(irq.control, ctl::IRQ_DISARM, src, 0).is_err() {
            out!("ERR disarm {}", SOURCE_NAMES[src as usize]);
            ok = false;
        }
    }
    let strays = [0u64, 1].map(|w| sys::pmic_control(irq.control, ctl::IRQ_STRAY, w, 0).unwrap_or(u64::MAX));
    // Polled events per source: debounced presses and releases for the keys, raw level changes for the pins.
    let polled: [u32; 7] = [
        run.keys.presses[0] + run.keys.releases[0],
        run.keys.presses[2] + run.keys.releases[2],
        run.keys.presses[1] + run.keys.releases[1],
        run.pin_trans[0], run.pin_trans[1], run.pin_trans[2], run.pin_trans[3],
    ];
    let (mut missed, mut extra) = (0u32, 0u32);
    for i in 0..7 {
        out!("irq {:<7} edges {} polled {}", SOURCE_NAMES[i], edges[i], polled[i]);
        missed += polled[i].saturating_sub(edges[i]);
        extra += edges[i].saturating_sub(polled[i]);
    }
    let pmic_edges: u32 = edges[..3].iter().sum();
    let tlmm_edges: u32 = edges[3..].iter().sum();
    out!("irq: pmic {pmic_edges} tlmm {tlmm_edges} stray {} missed {missed} extra {extra}", strays[0] + strays[1]);
    out!("irq wakes: spmi {} tlmm {} masked {}", irq.wakes[0], irq.wakes[1], irq.masked.iter().any(|&m| m) as u8);
    if strays != [0, 0] || missed != 0 || irq.masked.iter().any(|&m| m) {
        ok = false;
    }
    let _ = sys::close(irq.bound[0]);
    let _ = sys::close(irq.bound[1]);
    Some(ok)
}
