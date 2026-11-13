//! Bluetooth phone checker (phone/plans/bluetooth.md): one finite stage per
//! boot, chosen in init.conf with `%btcheck-stage=N`. Stage 2 (the read-only
//! inventory) has run; the kernel now also routes the pins and attaches the
//! engine in UART_ATTACH, so only stage 3 is built:
//!
//! Stage 3: acquire the Bluetooth power profile 8 (clock votes and the L7A,
//! L17A, L25A rails) from `resource/qcom-bt-power`; UART_ATTACH; only with
//! `%bt-loopback=1`, a few bytes through the engine's internal loopback at
//! 115200 (the pattern holds neither 0xFC nor 0xC0; Linux's sequence has no
//! such check, so it is off by default); then the WCN3990 start-up of
//! driver/qca-bt over UART_LINE/SEND/RECV: power-off and power-on bytes,
//! version query, baud switch to 3.2 Mbaud, patch and NVM download, HCI_Reset;
//! then driver/bt-host's start-up (HCI_Reset, Read_Local_Version, Read_BD_ADDR,
//! Read_Buffer_Size, LE_Read_Buffer_Size, the two event masks). Nothing here
//! scans, advertises or connects; no address is printed. Last, the
//! pre-shutdown command and the power-off byte, so Android finds the chip
//! idle. Prints timings, the UART error counters and one PASS/FAIL line that
//! names the first failing step; a refused UART call is printed with its name
//! and the kernel's error (the kernel prints its reason just before). Around
//! the power bytes it looks at the line five times (before 0xC0, after 0xC0's
//! settle, as soon as 0xFC has left, at the port reopen 100 ms later, and
//! where start-up stopped) and prints, for each, the CTS and RX levels the
//! engine sees, the pad levels of the CTS, RTS, TX and RX pins, whether the
//! transmitter is empty, the bytes received so far and the error counters.
//! While each power byte leaves it samples the TX pin (low samples out of all,
//! and how long the byte took); during the version wait it samples the RX
//! line (engine and pin) and the RTS pin. Those separate a TX pin that never
//! moves, an RTS never asserted and a chip that never answers.
//!
//! ```text
//! check-timeout 10000
//! native-check btcheck 0 @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %btcheck-stage=3 %bt-patch-bytes=217676 %bt-nvm-bytes=4619
//! sleep 5000
//! reboot
//! ```
//!
//! Build from `dross/`:
//! `cargo build --locked --offline --release --manifest-path phone/btcheck/Cargo.toml
//! --target aarch64-unknown-none`, then `python3 rv64/module.py` on the ELF.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use bt_host::{Host, HostEvent, hci::PacketType as HciType};
use dross_rt::{Error, Handle, abi::vm, bootstrap::Bootstrap, println, sys};
use qca_bt::{
    h4::PacketType,
    link::{Link, LinkError},
    port::{Line, Port},
    startup::{Config, Shutdown, Stage, Startup, Step},
    vendor::{POWER_OFF_PULSE, POWER_ON_PULSE},
};
dross_rt::main!(main);

/// UART_ATTACH result bits, as kernel qcom_bt_uart.rs defines them.
const PINS_DIFFER: u64 = 1 << 8;
const HANDOFF_OK: u64 = 1 << 9;
const PASS: u64 = 1 << 10;
const ATTACHED_PORT: u64 = 1 << 11;
/// Everything from the first UART byte to HCI ready must fit in this, well
/// inside the 15 s boot (the download alone is about 0.7 s at 3.2 Mbaud).
const START_BUDGET_MS: u64 = 6000;
/// Bound on each controller answer during start-up, the version reply first.
/// Linux waits up to HCI_INIT_TIMEOUT, 10 s (btqca.c:40-41; hci.h); 3 s
/// is what fits START_BUDGET_MS with the download after it.
const START_REPLY_MS: u64 = 3000;
/// Bound on the pre-shutdown answer at shutdown.
const REPLY_MS: u64 = 1000;
/// Loopback pattern: no 0xFC (power on) and no 0xC0 (power off).
const PATTERN: [u8; 8] = [0x55, 0xaa, 0x33, 0xcc, 0x0f, 0xf0, 0x69, 0x96];

fn now_ms() -> u64 {
    sys::clock() / 1_000_000
}

fn main(handle: Handle) -> i32 {
    let code = match Bootstrap::read(handle) {
        Ok(boot) => match boot.value_u64("btcheck-stage") {
            Some(3) => stage3(&boot),
            Some(n) => {
                println!("btcheck: stage {n} is not built");
                1
            }
            None => {
                println!("btcheck: no btcheck-stage value");
                1
            }
        },
        Err(e) => {
            println!("btcheck: bootstrap refused {e:?}");
            1
        }
    };
    sys::log_written();
    code
}

/// A boot module mapped read-only, cut to the length init.conf names.
fn module(boot: &Bootstrap, name: &str, key: &str) -> Result<&'static [u8], &'static str> {
    let h = boot.handle(name).ok_or("module handle missing")?;
    let bytes = boot.value_u64(key).ok_or("module length missing")?;
    let size = sys::mem_size(h).map_err(|_| "module size")?;
    if bytes == 0 || bytes > size {
        return Err("module shorter than its length");
    }
    let at = sys::vm_map(h, 0, size, 0, vm::READ).map_err(|_| "module map")?;
    // SAFETY: a read-only mapping of `size` bytes that stays until exit.
    Ok(unsafe { core::slice::from_raw_parts(at as *const u8, bytes as usize) })
}

/// One look at the line: the UART_SEND state word (CTS and RX levels,
/// transmitter idle and FIFO empty, pad levels), the bytes UART_RECV has
/// returned so far (the RX FIFO drained first), and the UART_RECV error
/// counters.
#[derive(Clone, Copy)]
struct Look {
    state: u64,
    bytes: u64,
    counters: Option<u64>,
}
/// Where the looks are taken: just before the power-off byte; after its
/// settle (flow on), before the line goes to 115200 without flow; as soon as
/// the power-on byte has left and flow is on again; at the port reopen 100 ms
/// later; where start-up stopped.
const BEFORE_OFF: usize = 0;
const AFTER_OFF: usize = 1;
const ON_LEFT: usize = 2;
const AFTER_ON: usize = 3;
const STOPPED: usize = 4;
const LOOKS: usize = 5;
/// UART_SEND state word: bit 34 RX and 35 CTS as the engine sees them; bits
/// 39:36 the pad levels of GPIO45 CTS, 46 RTS, 47 TX, 48 RX (kernel
/// qcom_bt_uart.rs send_word).
const RX: u32 = 34;
const CTS: u32 = 35;
const PAD_CTS: u32 = 36;
const PAD_RTS: u32 = 37;
const PAD_TX: u32 = 38;
const PAD_RX: u32 = 39;
/// How long the TX pin is sampled after a power byte is queued: one byte is
/// 4.17 ms at 2400 baud and 87 us at 115200.
const SAMPLE_OFF_MS: u64 = 10;
const SAMPLE_ON_MS: u64 = 2;

fn bit(word: u64, at: u32) -> u64 {
    word >> at & 1
}
fn pins(word: u64) -> String {
    format!("{}{}{}{}", bit(word, PAD_CTS), bit(word, PAD_RTS), bit(word, PAD_TX), bit(word, PAD_RX))
}

/// TX pin samples while one power byte left: how many, how many low, and
/// microseconds from the send until the transmitter was idle (None: still
/// busy at the end of the window).
#[derive(Clone, Copy, Default)]
struct TxSamples {
    n: u32,
    low: u32,
    left_us: Option<u64>,
}
/// Samples during the version wait (one per receive poll): RX low as the
/// engine sees it and at the pin, RTS pin high (not ready), CTS high.
#[derive(Clone, Copy, Default)]
struct WaitSamples {
    n: u32,
    rx_low: u32,
    rx_pin_low: u32,
    rts_high: u32,
    cts_high: u32,
}

/// The kernel-owned UART as qca-bt sees it. Records when the power-on byte
/// left, the looks around the power bytes, every byte received, and the last
/// refused call.
struct Uart {
    lease: Handle,
    line: Option<Line>,
    pulse_ms: Option<u64>,
    looks: [Option<Look>; LOOKS],
    /// TX pin while 0xC0 and while 0xFC left.
    tx_samples: [Option<TxSamples>; 2],
    /// From the port reopen until the first byte or the stop look.
    watching: bool,
    wait: WaitSamples,
    /// Bytes UART_RECV returned, and the first few of them.
    rx_bytes: u64,
    rx_first: [u8; 8],
    rx_first_len: usize,
    /// The last call the kernel refused and its error.
    refused: Option<(&'static str, Error)>,
}
const LINE_CALLS: [&str; 4] =
    ["UART_LINE 2400 no flow", "UART_LINE 115200 no flow", "UART_LINE 115200 flow", "UART_LINE 3200000 flow"];
impl Uart {
    fn new(lease: Handle) -> Self {
        Self {
            lease,
            line: None,
            pulse_ms: None,
            looks: [None; LOOKS],
            tx_samples: [None; 2],
            watching: false,
            wait: WaitSamples::default(),
            rx_bytes: 0,
            rx_first: [0; 8],
            rx_first_len: 0,
            refused: None,
        }
    }
    /// Drain the RX FIFO (qca-bt discards these bytes at the port reopen in
    /// any case), then record a look at `at`.
    fn look(&mut self, at: usize) -> Result<(), Error> {
        if at == STOPPED {
            self.watching = false;
        }
        let mut scratch = [0u8; 64];
        for _ in 0..16 {
            if self.recv(&mut scratch)? == 0 {
                break;
            }
        }
        let state = self.state()?;
        let counters = sys::uart_counters(self.lease).ok();
        self.looks[at] = Some(Look { state, bytes: self.rx_bytes, counters });
        Ok(())
    }
    /// One line per look taken; the first bytes received, if any.
    fn print_looks(&self, stopped: &str) {
        let names = ["before 0xC0", "after 0xC0", "0xFC left", "after 0xFC", stopped];
        for (name, look) in names.iter().zip(self.looks) {
            let Some(l) = look else { continue };
            let errors = match l.counters.map(counters) {
                Some([overrun, framing, brk, _]) => format!("overrun {overrun} framing {framing} break {brk}"),
                None => String::from("counters refused"),
            };
            println!(
                "btcheck: {name}: cts {} rx {}, pins cts/rts/tx/rx {}, tx {}, {} bytes in, {errors}",
                bit(l.state, CTS),
                bit(l.state, RX),
                pins(l.state),
                if l.state >> 32 & 3 == 3 { "empty" } else { "busy" },
                l.bytes
            );
        }
        for (name, t) in ["0xC0", "0xFC"].iter().zip(self.tx_samples) {
            let Some(t) = t else { continue };
            match t.left_us {
                Some(us) => println!("btcheck: TX pin during {name}: low in {} of {} samples; left in {us} us", t.low, t.n),
                None => println!("btcheck: TX pin during {name}: low in {} of {} samples; still busy", t.low, t.n),
            }
        }
        let w = self.wait;
        if w.n > 0 {
            println!(
                "btcheck: version wait {} samples: rx low {} (pin {}), rts pin high {}, cts high {}",
                w.n, w.rx_low, w.rx_pin_low, w.rts_high, w.cts_high
            );
        }
        if self.rx_first_len > 0 {
            println!("btcheck: first bytes in: {:02x?}", &self.rx_first[..self.rx_first_len]);
        }
    }
    /// Polls the state word from the send of a power byte until the
    /// transmitter is idle with its FIFO empty or `window_ms` has passed,
    /// counting samples with the TX pin low.
    fn sample_tx(&mut self, sent_ns: u64, window_ms: u64) -> Result<TxSamples, Error> {
        let mut t = TxSamples::default();
        let until = sent_ns + window_ms * 1_000_000;
        loop {
            let w = self.state()?;
            let now = sys::clock();
            t.n += 1;
            t.low += (bit(w, PAD_TX) == 0) as u32;
            if w >> 32 & 3 == 3 {
                t.left_us = Some((now - sent_ns) / 1000);
                return Ok(t);
            }
            if now >= until {
                return Ok(t);
            }
        }
    }
    /// Records the result of `call` (a refusal, or none after a success),
    /// then passes it on.
    fn check<T>(&mut self, call: &'static str, r: Result<T, Error>) -> Result<T, Error> {
        self.refused = r.as_ref().err().map(|&e| (call, e));
        r
    }
    fn state(&mut self) -> Result<u64, Error> {
        let r = sys::uart_send(self.lease, &[]);
        self.check("UART_SEND state", r)
    }
    /// One line naming the last refused call, if any.
    fn print_refusal(&self) {
        if let Some((call, e)) = self.refused {
            println!("btcheck: refused by {call}: {e:?}");
        }
    }
}
impl Port for Uart {
    type Error = Error;
    fn send(&mut self, bytes: &[u8]) -> Result<usize, Error> {
        let pulse = self.pulse_ms.is_none() && self.line == Some(Line::Init115200NoFlow) && bytes == [POWER_ON_PULSE];
        // The start-up's power-off byte; shutdown's comes after the looks.
        let off = self.looks[BEFORE_OFF].is_none() && self.line == Some(Line::Boot2400NoFlow) && bytes == [POWER_OFF_PULSE];
        if off {
            self.look(BEFORE_OFF)?;
        }
        let sent_ns = sys::clock();
        let r = sys::uart_send(self.lease, bytes);
        let taken = (self.check("UART_SEND", r)? & 0xffff_ffff) as usize;
        if off && taken == 1 {
            self.tx_samples[0] = Some(self.sample_tx(sent_ns, SAMPLE_OFF_MS)?);
        }
        if pulse && taken == 1 {
            self.pulse_ms = Some(now_ms());
            self.tx_samples[1] = Some(self.sample_tx(sent_ns, SAMPLE_ON_MS)?);
        }
        Ok(taken)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.watching {
            let w = self.state()?;
            let s = &mut self.wait;
            s.n += 1;
            s.rx_low += (bit(w, RX) == 0) as u32;
            s.rx_pin_low += (bit(w, PAD_RX) == 0) as u32;
            s.rts_high += bit(w, PAD_RTS) as u32;
            s.cts_high += bit(w, CTS) as u32;
        }
        let r = sys::uart_recv(self.lease, buf);
        let n = self.check("UART_RECV", r)?;
        if n > 0 {
            self.watching = false;
        }
        let keep = n.min(self.rx_first.len() - self.rx_first_len);
        self.rx_first[self.rx_first_len..self.rx_first_len + keep].copy_from_slice(&buf[..keep]);
        self.rx_first_len += keep;
        self.rx_bytes += n as u64;
        Ok(n)
    }
    fn set_line(&mut self, line: Line) -> Result<(), Error> {
        let state = match line {
            Line::Boot2400NoFlow => 0,
            Line::Init115200NoFlow => 1,
            Line::Init115200Flow => 2,
            Line::Run3200000Flow => 3,
        };
        let call = LINE_CALLS[state as usize];
        // After the power-off byte's settle, before 115200 for the power-on byte.
        if line == Line::Init115200NoFlow && self.looks[BEFORE_OFF].is_some() && self.looks[AFTER_OFF].is_none() {
            self.look(AFTER_OFF)?;
        }
        // The kernel refuses a line change while a byte is still leaving;
        // give the transmitter up to 5 ms, then ask once more.
        let mut r = sys::uart_line(self.lease, state, false);
        if let Err(Error::Busy) = r {
            let until = now_ms() + 5;
            while self.state()? >> 32 & 1 != 1 && now_ms() < until {
                sys::yield_now();
            }
            r = sys::uart_line(self.lease, state, false);
        }
        self.check(call, r)?;
        self.line = Some(line);
        if line == Line::Init115200Flow && self.pulse_ms.is_some() {
            // Flow back on as soon as the power-on byte has left; then qca-bt's
            // port reopen, 100 ms after it, and the version wait.
            if self.looks[ON_LEFT].is_none() {
                self.look(ON_LEFT)?;
            } else if self.looks[AFTER_ON].is_none() {
                self.look(AFTER_ON)?;
                self.watching = true;
            }
        }
        Ok(())
    }
    fn tx_empty(&mut self) -> Result<bool, Error> {
        Ok(self.state()? >> 32 & 3 == 3)
    }
    /// UART_SEND with flush 1: the kernel ends an unfinished transmit.
    fn flush_tx(&mut self) -> Result<(), Error> {
        let r = sys::uart_flush(self.lease);
        self.check("UART_SEND flush", r).map(|_| ())
    }
    fn now_ms(&mut self) -> u64 {
        now_ms()
    }
}

/// Counters word of UART_RECV: (overrun, framing, break, parity).
fn counters(word: u64) -> [u64; 4] {
    [word & 0xffff, word >> 16 & 0xffff, word >> 32 & 0xffff, word >> 48 & 0xff]
}

struct Verdict {
    first: Option<&'static str>,
}
impl Verdict {
    fn fail(&mut self, step: &'static str) {
        if self.first.is_none() {
            self.first = Some(step);
        }
    }
}

fn stage3(boot: &Bootstrap) -> i32 {
    let mut v = Verdict { first: None };
    let Some(authority) = boot.handle("resource/qcom-bt-power") else {
        println!("btcheck: stage 3 FAIL at power: no resource/qcom-bt-power");
        return 1;
    };
    let (patch, nvm) = match (
        module(boot, "firmware/crbtfw21", "bt-patch-bytes"),
        module(boot, "firmware/crnv21", "bt-nvm-bytes"),
    ) {
        (Ok(p), Ok(n)) => (p, n),
        (Err(e), _) | (_, Err(e)) => {
            println!("btcheck: stage 3 FAIL at firmware: {e}");
            return 1;
        }
    };
    // The TLV header's length must cover exactly the module's named length.
    if patch.len() < 4 || (u32::from_le_bytes([patch[0], patch[1], patch[2], patch[3]]) >> 8) as usize + 4 != patch.len() {
        println!("btcheck: stage 3 FAIL at firmware: patch length differs from its TLV header");
        return 1;
    }
    let mut nvm: Vec<u8> = nvm.to_vec();
    let lease = match sys::platform_power_acquire(authority) {
        Ok(lease) => lease,
        Err(e) => {
            println!("btcheck: stage 3 FAIL at power: {e:?}");
            return 1;
        }
    };
    match sys::uart_attach(lease) {
        Ok(word) if word & ATTACHED_PORT != 0 => println!(
            "btcheck: attached, path ({}), pins {}",
            (word & 0xff) as u8 as char,
            if word & PINS_DIFFER != 0 { "routed to qup6" } else { "were stock" }
        ),
        Ok(word) => {
            println!(
                "btcheck: stage 3 FAIL at attach: word {word:x} (inventory {}, engine {})",
                if word & PASS != 0 { "ok" } else { "failed" },
                if word & HANDOFF_OK != 0 { "idle" } else { "refused" }
            );
            return 1;
        }
        Err(e) => {
            println!("btcheck: stage 3 FAIL at attach: {e:?}");
            return 1;
        }
    }
    if boot.value_u64("bt-loopback") == Some(1) {
        match loopback(lease) {
            Ok(()) => println!("btcheck: loopback 115200 {} bytes OK", PATTERN.len()),
            Err(why) => {
                println!("btcheck: loopback FAIL: {why}");
                v.fail("loopback");
            }
        }
    }
    let ok = controller(lease, patch, &mut nvm, &mut v);
    match sys::uart_counters(lease) {
        Ok(word) => {
            let [overrun, framing, brk, parity] = counters(word);
            println!(
                "btcheck: uart overrun {overrun} framing {framing} break {brk} parity {parity} cancelled {}{}",
                word >> 56 & 0x7f,
                if word >> 63 != 0 { ", port poisoned" } else { "" }
            );
        }
        Err(e) => println!("btcheck: uart counters refused {e:?}"),
    }
    match (ok, v.first) {
        (true, None) => {
            println!("btcheck: stage 3 PASS");
            0
        }
        (_, first) => {
            println!("btcheck: stage 3 FAIL at {}", first.unwrap_or("controller"));
            1
        }
    }
}

/// Internal loopback at 115200 with flow control (RTS looped to CTS), a few
/// bytes, then loopback off; the kernel ends a loopback transmit still
/// unfinished then. RX is drained first. Each failure names the call and the
/// kernel's error; when the bytes did not come back, one line gives the
/// transmitter state and the CTS/RX levels.
fn loopback(lease: Handle) -> Result<(), String> {
    sys::uart_line(lease, 2, true).map_err(|e| format!("{} loopback on: {e:?}", LINE_CALLS[2]))?;
    let result = loop_bytes(lease);
    if result.is_err() {
        match sys::uart_send(lease, &[]) {
            Ok(w) => println!(
                "btcheck: loopback transmitter {}, TX FIFO {}, cts {} rx {}",
                if w >> 32 & 1 != 0 { "idle" } else { "running" },
                if w >> 33 & 1 != 0 { "empty" } else { "not empty" },
                w >> 35 & 1,
                w >> 34 & 1
            ),
            Err(e) => println!("btcheck: loopback state refused by UART_SEND state: {e:?}"),
        }
    }
    let off = sys::uart_line(lease, 2, false).map(|_| ()).map_err(|e| format!("{} loopback off: {e:?}", LINE_CALLS[2]));
    match (result, off) {
        (Ok(()), off) => off,
        (Err(why), Ok(())) => Err(why),
        (Err(why), Err(off)) => Err(format!("{why}; {off}")),
    }
}
fn loop_bytes(lease: Handle) -> Result<(), String> {
    let recv_refused = |e| format!("UART_RECV: {e:?}");
    let mut scratch = [0u8; 64];
    for _ in 0..16 {
        if sys::uart_recv(lease, &mut scratch).map_err(recv_refused)? == 0 {
            break;
        }
    }
    let taken = sys::uart_send(lease, &PATTERN).map_err(|e| format!("UART_SEND: {e:?}"))? & 0xffff_ffff;
    if taken != PATTERN.len() as u64 {
        return Err(format!("UART_SEND took {taken} of {} bytes", PATTERN.len()));
    }
    let mut got = [0u8; PATTERN.len()];
    let mut have = 0;
    let until = now_ms() + 20;
    while have < got.len() && now_ms() < until {
        have += sys::uart_recv(lease, &mut got[have..]).map_err(recv_refused)?;
    }
    if have != got.len() {
        return Err(format!("{have} of {} bytes back in 20 ms", got.len()));
    }
    if got != PATTERN {
        return Err(format!("bytes differ: {got:02x?}"));
    }
    Ok(())
}

fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::PowerOff => "power-off byte",
        Stage::PowerOn => "power-on byte",
        Stage::Version => "version",
        Stage::Files => "files",
        Stage::Baud => "baud switch",
        Stage::Patch => "patch",
        Stage::Nvm => "nvm",
        Stage::Reset => "HCI reset",
        Stage::PreShutdown => "pre-shutdown",
    }
}

/// Start-up, host start-up, shutdown. False on any failure (recorded in `v`).
fn controller(lease: Handle, patch: &'static [u8], nvm: &mut [u8], v: &mut Verdict) -> bool {
    let uart = Uart::new(lease);
    let config = Config { reply_timeout_ms: START_REPLY_MS, patch_product: 0x000a, patch_version: None };
    let mut s = Startup::new(uart, config);
    let begin = now_ms();
    let deadline = begin + START_BUDGET_MS;
    let mut nvm = Some(nvm);
    let mut version_ms = None;
    // Counters when the version reply came: errors before it belong to the
    // chip's power-up, after it to the link.
    let mut baseline = None;
    let mut started = false;
    loop {
        if now_ms() > deadline {
            println!("btcheck: start-up over {START_BUDGET_MS} ms");
            v.fail("time");
            break;
        }
        let step = s.step();
        if version_ms.is_none() && s.version().is_some() {
            version_ms = Some(now_ms());
            baseline = sys::uart_counters(lease).ok();
        }
        match step {
            Ok(Step::Busy) => {}
            Ok(Step::Wait(_)) => sys::yield_now(),
            Ok(Step::NeedFiles(names)) => {
                let ver = s.version().unwrap();
                let from = s.port().pulse_ms.unwrap_or(begin);
                println!(
                    "btcheck: version product {:08x} patch {:04x} rom {:04x} soc {:08x}, {} ms after 0xFC",
                    ver.product_id,
                    ver.patch_ver,
                    ver.rom_ver,
                    ver.soc_id,
                    version_ms.unwrap_or(from) - from
                );
                if names.patch.file() != "crbtfw21.tlv" || names.nvm.file() != "crnv21.bin" {
                    println!("btcheck: controller asks {} and {}; only crbtfw21/crnv21 are packed", names.patch.file(), names.nvm.file());
                    v.fail("files");
                    break;
                }
                if let Err(e) = s.provide_files(patch, nvm.take().unwrap()) {
                    println!("btcheck: files refused {e:?}");
                    v.fail("files");
                    break;
                }
            }
            Ok(Step::Done) => {
                started = true;
                break;
            }
            Err(e) => {
                use qca_bt::startup::Error as E;
                let stage = match e {
                    E::TxStuck(st) | E::Timeout(st) | E::Link(st) | E::Segment { stage: st, .. } => stage_name(st),
                    E::Version(_) => "version",
                    E::Patch(_) | E::Nvm(_) | E::Unexpected => "files",
                    E::CommandStatus { .. } => "vendor command",
                    E::ResetStatus(_) => "HCI reset",
                    E::Port(_) => "uart",
                };
                println!("btcheck: start-up failed at {stage}: {e:?}");
                let u = s.port();
                u.print_refusal();
                if u.look(STOPPED).is_err() {
                    u.print_refusal();
                }
                u.print_looks(if matches!(e, E::Timeout(Stage::Version)) { "after the version timeout" } else { "at the failure" });
                v.fail(stage);
                break;
            }
        }
    }
    if started {
        s.port().print_looks("");
    }
    if started && let Some(r) = s.report() {
        let t = r.timings;
        println!(
            "btcheck: baud switch {} ms; patch {} segments in {} ms; nvm {} segments in {} ms; reset {} ms",
            t.baud.saturating_sub(t.version),
            r.patch_segments,
            t.patch.saturating_sub(t.baud),
            r.nvm_segments,
            t.nvm.saturating_sub(t.patch),
            t.reset.saturating_sub(t.nvm)
        );
    }
    let mut link = s.into_link();
    let mut ready = false;
    if started {
        match host(&mut link, deadline) {
            Ok(()) => {
                ready = true;
                println!("btcheck: HCI ready {} ms after the first UART byte", now_ms() - begin);
            }
            Err(step) => v.fail(step),
        }
        let after = sys::uart_counters(lease).ok();
        if after.is_none() || baseline.is_none() || after.map(counters) != baseline.map(counters) {
            println!("btcheck: UART errors after the version reply (or counters unread)");
            v.fail("uart errors");
        }
        let c = link.ibs().counters();
        let st = link.stats();
        println!(
            "btcheck: ibs sent wake/ack/sleep {}/{}/{} got {}/{}/{}; rx {} bytes, frame errors {}",
            c.sent_wakes,
            c.sent_wake_acks,
            c.sent_sleeps,
            c.received_wakes,
            c.received_wake_acks,
            c.received_sleeps,
            st.bytes_received,
            st.framing_errors
        );
    }
    // qca_power_off with the pre-shutdown command once HCI is up, else
    // qca_power_shutdown: the power-off byte only.
    let mut sd = Shutdown::new(link, started, REPLY_MS);
    let until = now_ms() + 2 * REPLY_MS;
    let off = loop {
        match sd.step() {
            Ok(Step::Done) => break sd.report(),
            Ok(_) if now_ms() > until => break None,
            Ok(_) => sys::yield_now(),
            Err(e) => {
                println!("btcheck: shutdown failed {e:?}");
                sd.port().print_refusal();
                break None;
            }
        }
    };
    match off {
        Some(r) => println!(
            "btcheck: shutdown: pre-shutdown {}, power-off byte {}",
            if !started { "skipped" } else if r.pre_shutdown_answered { "answered" } else { "unanswered" },
            if r.pulse_sent { "sent" } else { "NOT sent" }
        ),
        None => {
            println!("btcheck: shutdown did not finish");
            v.fail("shutdown");
        }
    }
    started && ready && v.first.is_none()
}

/// driver/bt-host start-up over the link: HCI_Reset, Read_Local_Version,
/// Read_BD_ADDR (kept as a flag only), Read_Buffer_Size, LE_Read_Buffer_Size
/// and the event masks. No radio command.
fn host(link: &mut Link<Uart>, deadline: u64) -> Result<(), &'static str> {
    let mut host = Host::new(bt_host::Config::default()).map_err(|_| "host config")?;
    host.start(now_ms()).map_err(|_| "host start")?;
    let mut pending: Option<(PacketType, Vec<u8>)> = None;
    loop {
        let now = now_ms();
        if now > deadline {
            println!("btcheck: host start-up over budget");
            return Err("time");
        }
        if pending.is_none() {
            pending = host.poll_transmit().map(|t| {
                let kind = match t.kind {
                    HciType::Command => PacketType::Command,
                    HciType::Acl => PacketType::Acl,
                    HciType::Event => PacketType::Event,
                };
                (kind, t.bytes)
            });
        }
        if let Some((kind, bytes)) = &pending {
            match link.send_packet(*kind, bytes) {
                Ok(()) => pending = None,
                Err(LinkError::QueueFull) => {}
                Err(e) => {
                    println!("btcheck: host send failed {e:?}");
                    link.port().print_refusal();
                    return Err("host link");
                }
            }
        }
        match link.poll() {
            Ok(Some(p)) => {
                let kind = match p.kind {
                    PacketType::Event => Some(HciType::Event),
                    PacketType::Acl => Some(HciType::Acl),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let _ = host.handle_packet(now, kind, p.bytes);
                }
            }
            Ok(None) => sys::yield_now(),
            Err(e) => {
                println!("btcheck: host receive failed {e:?}");
                link.port().print_refusal();
                return Err("host link");
            }
        }
        host.tick(now_ms());
        while let Some(event) = host.poll_event() {
            match event {
                HostEvent::Ready(info) => {
                    let ver = info.version;
                    println!(
                        "btcheck: HCI {} rev {:04x}, LMP {} sub {:04x}, manufacturer {:04x}",
                        ver.hci_version, ver.hci_subversion, ver.lmp_version, ver.lmp_subversion, ver.company_id
                    );
                    println!(
                        "btcheck: LE ACL {} bytes x {}{}",
                        info.le_buffer.acl_length,
                        info.le_buffer.acl_packets,
                        if info.shared_buffers { " (shared buffers)" } else { "" }
                    );
                    return Ok(());
                }
                HostEvent::Failed(f) => {
                    println!("btcheck: host start-up failed at {:?}: {:?}", f.step, f.kind);
                    return Err("host start-up");
                }
                _ => {}
            }
        }
    }
}
