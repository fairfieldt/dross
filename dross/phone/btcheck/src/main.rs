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
//! From the baud command on it keeps the bytes received (up to 128; bytes the
//! kernel drops with a parity or GP1 error never arrive, but are counted) and
//! prints them in hex with the time of the first relative to the line change
//! to 3.2 Mbaud, and the error counters at the command, just before and just
//! after the change, and at the end. It prints the RTS pin when the command
//! has left, and samples RTS, RX (pin) and CTS at every receive poll during
//! the wait and after the change, as runs of RTS levels with their times, so
//! the moment RTS goes ready shows. It times the UART_LINE call. If no answer
//! comes, it keeps reading for 100 ms more (Linux's reply window again), then
//! sends the version query once at 3.2 Mbaud and once at 115200, and prints
//! each result with the bytes it brought.
//!
//! All of that is printed only when start-up fails. A successful run prints
//! one line for the baud switch (when 3.2 Mbaud came, when the patch began,
//! the stale and junk bytes the receiver dropped, the UART errors around the
//! switch), the timings, the HCI lines and the counters. UART errors before
//! the patch began (the power bytes, the line changes) are printed but do not
//! fail the run; errors after it do.
//!
//! `%bt-baud-wait-us=N` (1000-10000, Linux's usleep_range(1000, 10000); default
//! 2000, qca-bt BAUD_SETTLE_US) is the wait after the baud command has left,
//! before the line change.
//!
//! `%bt-loopback=1` also sends 96 bytes through the internal loopback at
//! 115200 and at 3.2 Mbaud and prints how long each took to leave (expected
//! 8333 us and 300 us at 10 bits per byte), which measures the engine's rate.
//!
//! `%bt-baud=115200` (diagnostics only; the default is 3200000) stops after the
//! version at 115200 and prints "baud stage skipped": the patch would take
//! about 19 s at 115200, longer than the boot.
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
    startup::{BAUD_SETTLE_RANGE_US, BAUD_SETTLE_US, Config, Shutdown, Stage, Startup, Step},
    vendor::{
        EDL_PATCH_CMD_OPCODE, EDL_PATCH_VER_REQ_CMD, HCI_EV_VENDOR, POWER_OFF_PULSE, POWER_ON_PULSE,
        QCA_BAUDRATE_3200000, baud_frame,
    },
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
/// Bytes kept from the baud command on, and from each rate probe.
const CAPTURE: usize = 128;
/// Wait for the version answer in each rate probe.
const PROBE_MS: u64 = 200;
/// After a baud timeout, more reading before the probes: Linux's 100 ms
/// reply window (hci_qca.c:1538) once more.
const LINGER_MS: u64 = 100;
/// Loopback pattern: no 0xFC (power on) and no 0xC0 (power off).
const PATTERN: [u8; 8] = [0x55, 0xaa, 0x33, 0xcc, 0x0f, 0xf0, 0x69, 0x96];
/// Bytes per loopback rate check: 24 words, below the RTS watermark (30), so
/// the transmitter never waits for the reader.
const LOOP_BYTES: usize = 96;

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

/// Bytes received from a point on (the baud command, a probe): the first
/// CAPTURE of them, how many in all, and when the first came.
#[derive(Clone, Copy)]
struct Capture {
    bytes: [u8; CAPTURE],
    len: usize,
    total: u64,
    first_ns: Option<u64>,
}
impl Capture {
    const fn new() -> Self {
        Self { bytes: [0; CAPTURE], len: 0, total: 0, first_ns: None }
    }
    fn push(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() && self.first_ns.is_none() {
            self.first_ns = Some(sys::clock());
        }
        let keep = bytes.len().min(CAPTURE - self.len);
        self.bytes[self.len..self.len + keep].copy_from_slice(&bytes[..keep]);
        self.len += keep;
        self.total += bytes.len() as u64;
    }
    /// The kept bytes in hex, 32 to a line in groups of four.
    fn print_hex(&self) {
        for (i, chunk) in self.bytes[..self.len].chunks(32).enumerate() {
            let mut line = String::new();
            for (j, b) in chunk.iter().enumerate() {
                if j > 0 && j % 4 == 0 {
                    line.push(' ');
                }
                line.push_str(&format!("{b:02x}"));
            }
            println!("btcheck:   {:2}-{:2}: {line}", i * 32, i * 32 + chunk.len() - 1);
        }
    }
}
/// The line change to 3.2 Mbaud: when it was asked and when UART_LINE
/// returned, and the error counters just before and just after it.
#[derive(Clone, Copy)]
struct Switch {
    baud_sent_ns: u64,
    asked_ns: u64,
    at_ns: u64,
    before: Option<u64>,
    after: Option<u64>,
}

/// Line samples, one per receive poll, from a starting time: RTS pin levels as
/// runs (level, polls, microseconds from the start to the run's first poll),
/// RX pin low and CTS high counts.
#[derive(Clone, Copy)]
struct Trace {
    from_ns: u64,
    n: u32,
    rts_high: u32,
    rx_pin_low: u32,
    cts_high: u32,
    runs: [(u8, u32, u64); 8],
    nruns: usize,
    /// Polls from the start of a ninth run on, not kept as runs.
    more: u32,
}
impl Trace {
    const fn new(from_ns: u64) -> Self {
        Self { from_ns, n: 0, rts_high: 0, rx_pin_low: 0, cts_high: 0, runs: [(0, 0, 0); 8], nruns: 0, more: 0 }
    }
    fn push(&mut self, word: u64, at_ns: u64) {
        let rts = bit(word, PAD_RTS) as u8;
        self.n += 1;
        self.rts_high += u32::from(rts);
        self.rx_pin_low += (bit(word, PAD_RX) == 0) as u32;
        self.cts_high += bit(word, CTS) as u32;
        match self.nruns {
            _ if self.more > 0 => self.more += 1,
            n if n > 0 && self.runs[n - 1].0 == rts => self.runs[n - 1].1 += 1,
            n if n < self.runs.len() => {
                self.runs[n] = (rts, 1, at_ns.saturating_sub(self.from_ns) / 1000);
                self.nruns += 1;
            }
            _ => self.more = 1,
        }
    }
    fn print(&self, name: &str) {
        if self.n == 0 {
            println!("btcheck: {name}: no poll");
            return;
        }
        let mut runs = String::new();
        for &(level, polls, us) in &self.runs[..self.nruns] {
            runs.push_str(&format!(" {level}x{polls}@{us}us"));
        }
        if self.more > 0 {
            runs.push_str(&format!(" then {} polls not shown", self.more));
        }
        println!(
            "btcheck: {name}: {} polls, rts pin high {} (runs level x polls @ start:{runs}), rx pin low {}, cts high {}",
            self.n, self.rts_high, self.rx_pin_low, self.cts_high
        );
    }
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
    /// From the baud command on; then each probe's own.
    capture: Option<Capture>,
    baud_sent_ns: Option<u64>,
    /// Counters as the baud command was sent.
    baud_counters: Option<u64>,
    /// When the transmitter was first seen empty after the baud command, and
    /// the state word then (the RTS pin).
    baud_left: Option<(u64, u64)>,
    /// Receive polls between the command and the line change, and after it.
    settle_trace: Option<Trace>,
    reply_trace: Option<Trace>,
    /// Sampling the line at each receive, from the baud command until the
    /// first send after the change (the patch) or the probes.
    tracing: bool,
    switch: Option<Switch>,
    /// The first send after the change (the patch) and the counters then.
    patch_ns: Option<u64>,
    patch_counters: Option<u64>,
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
            capture: None,
            baud_sent_ns: None,
            baud_counters: None,
            baud_left: None,
            settle_trace: None,
            reply_trace: None,
            tracing: false,
            switch: None,
            patch_ns: None,
            patch_counters: None,
            refused: None,
        }
    }
    /// The baud switch in one line, for a run that got through it.
    fn print_baud_short(&self, stale: usize, skipped: u64) {
        let (Some(sw), Some(patch)) = (self.switch, self.patch_ns) else { return };
        let left = self.baud_left.map_or(sw.baud_sent_ns, |(at, _)| at);
        let errors = match (self.baud_counters.map(counters), self.patch_counters.map(counters)) {
            (Some([o0, f0, b0, p0]), Some([o1, f1, b1, p1])) => {
                format!("errors overrun +{} framing +{} break +{} parity +{}", o1 - o0, f1 - f0, b1 - b0, p1 - p0)
            }
            _ => String::from("counters refused"),
        };
        println!(
            "btcheck: 3.2 Mbaud {} us after the baud command left, patch {} us after that; dropped {stale} stale, {skipped} junk bytes; {errors}",
            sw.asked_ns.saturating_sub(left) / 1000,
            patch.saturating_sub(sw.at_ns) / 1000
        );
    }
    /// The bytes after the baud command, the RTS pin around it and the
    /// counters around the switch.
    fn print_baud(&self) {
        let Some(sent) = self.baud_sent_ns else { return };
        match self.baud_left {
            Some((at, word)) => println!(
                "btcheck: baud command left {} us after its send; then rts pin {} cts {} rx pin {}",
                (at - sent) / 1000,
                bit(word, PAD_RTS),
                bit(word, CTS),
                bit(word, PAD_RX)
            ),
            None => println!("btcheck: baud command never seen leaving"),
        }
        if let Some(t) = self.settle_trace {
            t.print("wait after the baud command");
        }
        let Some(sw) = self.switch else { return };
        let errors = |w: Option<u64>| match w.map(counters) {
            Some([_, framing, brk, _]) => format!("framing {framing} break {brk}"),
            None => String::from("counters refused"),
        };
        println!(
            "btcheck: 3.2 Mbaud asked {} us after the baud command's send ({} us after it left), UART_LINE took {} us; before it {}, after it {}",
            (sw.asked_ns - sw.baud_sent_ns) / 1000,
            self.baud_left.map_or(0, |(at, _)| sw.asked_ns.saturating_sub(at) / 1000),
            (sw.at_ns - sw.asked_ns) / 1000,
            errors(sw.before),
            errors(sw.after)
        );
        if let Some(t) = self.reply_trace {
            t.print("after the switch");
        }
        let delta = |a: Option<u64>, b: Option<u64>| match (a.map(counters), b.map(counters)) {
            (Some([o0, f0, b0, p0]), Some([o1, f1, b1, p1])) => {
                format!("overrun +{} framing +{} break +{} parity +{}", o1 - o0, f1 - f0, b1 - b0, p1 - p0)
            }
            _ => String::from("counters refused"),
        };
        let now = sys::uart_counters(self.lease).ok();
        println!(
            "btcheck: errors from the baud command to the switch: {}; from the switch to now: {}",
            delta(self.baud_counters, sw.before),
            delta(sw.after, now)
        );
        let Some(c) = self.capture else { return };
        match c.first_ns {
            Some(t) if t >= sw.at_ns => println!(
                "btcheck: {} bytes after the baud command, first {} us after the switch",
                c.total,
                (t - sw.at_ns) / 1000
            ),
            Some(t) => println!(
                "btcheck: {} bytes after the baud command, first {} us before the switch",
                c.total,
                (sw.at_ns - t) / 1000
            ),
            None => println!("btcheck: no byte after the baud command"),
        }
        c.print_hex();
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
        self.print_baud();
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
    /// Keeps receiving (and sampling the line) for `ms`, into the capture.
    fn linger(&mut self, ms: u64) {
        let until = now_ms() + ms;
        let mut scratch = [0u8; 64];
        while now_ms() < until {
            match self.recv(&mut scratch) {
                Ok(0) => sys::yield_now(),
                Ok(_) => {}
                Err(_) => {
                    self.print_refusal();
                    return;
                }
            }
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
        let baud = self.baud_sent_ns.is_none()
            && self.line == Some(Line::Init115200NoFlow)
            && bytes.starts_with(&baud_frame(QCA_BAUDRATE_3200000)[..3]);
        if baud {
            self.baud_counters = sys::uart_counters(self.lease).ok();
        }
        let patch = self.switch.is_some() && self.patch_ns.is_none();
        if patch {
            self.patch_counters = sys::uart_counters(self.lease).ok();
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
        if baud {
            self.baud_sent_ns = Some(sent_ns);
            self.capture = Some(Capture::new());
            self.settle_trace = Some(Trace::new(sent_ns));
            self.tracing = true;
        } else if patch {
            // The first send after the change (the patch) ends the trace.
            self.patch_ns = Some(sent_ns);
            self.tracing = false;
        }
        Ok(taken)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.tracing {
            let w = self.state()?;
            let now = sys::clock();
            let trace = if self.switch.is_some() { &mut self.reply_trace } else { &mut self.settle_trace };
            if let Some(t) = trace.as_mut() {
                t.push(w, now);
            }
        }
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
        if let Some(c) = self.capture.as_mut() {
            c.push(&buf[..n]);
        }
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
        // The counters just before and after the first change to 3.2 Mbaud.
        let switching = line == Line::Run3200000Flow && self.switch.is_none() && self.baud_sent_ns.is_some();
        let before = if switching { sys::uart_counters(self.lease).ok() } else { None };
        let asked_ns = sys::clock();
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
        if switching && let Some(baud_sent_ns) = self.baud_sent_ns {
            let at_ns = sys::clock();
            let after = sys::uart_counters(self.lease).ok();
            self.switch = Some(Switch { baud_sent_ns, asked_ns, at_ns, before, after });
            self.reply_trace = Some(Trace::new(at_ns));
        }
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
        let w = self.state()?;
        let empty = w >> 32 & 3 == 3;
        if empty && self.baud_sent_ns.is_some() && self.baud_left.is_none() {
            self.baud_left = Some((sys::clock(), w));
        }
        Ok(empty)
    }
    /// UART_SEND with flush 1: the kernel ends an unfinished transmit.
    fn flush_tx(&mut self) -> Result<(), Error> {
        let r = sys::uart_flush(self.lease);
        self.check("UART_SEND flush", r).map(|_| ())
    }
    fn now_ms(&mut self) -> u64 {
        now_ms()
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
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
    // %bt-baud: 3200000 (default) runs the whole start-up; 115200 stops after the version.
    let version_only = match boot.value_u64("bt-baud") {
        None | Some(3_200_000) => false,
        Some(115_200) => true,
        Some(n) => {
            println!("btcheck: stage 3 FAIL at config: bt-baud={n} (115200 or 3200000)");
            return 1;
        }
    };
    // %bt-baud-wait-us: the wait after the baud command, within Linux's range.
    let baud_wait_us = match boot.value_u64("bt-baud-wait-us") {
        None => BAUD_SETTLE_US,
        Some(n) if BAUD_SETTLE_RANGE_US.contains(&n) => n,
        Some(n) => {
            println!("btcheck: stage 3 FAIL at config: bt-baud-wait-us={n} (1000-10000)");
            return 1;
        }
    };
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
            Ok(()) => println!("btcheck: loopback 115200 and 3.2 Mbaud OK"),
            Err(why) => {
                println!("btcheck: loopback FAIL: {why}");
                v.fail("loopback");
            }
        }
    }
    let ok = controller(lease, patch, &mut nvm, &mut v, version_only, baud_wait_us);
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
            println!("btcheck: stage 3 PASS{}", if version_only { " (version only, bt-baud=115200)" } else { "" });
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
    let mut result = loop_bytes(lease);
    if result.is_ok() {
        result = loop_timed(lease, 2, 8_333).and_then(|()| {
            sys::uart_line(lease, 3, true).map_err(|e| format!("{} loopback on: {e:?}", LINE_CALLS[3]))?;
            loop_timed(lease, 3, 300)
        });
    }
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
/// LOOP_BYTES through the loopback on line `state`: the time from the send
/// until the transmitter is idle (expected `expect_us`, 10 bits per byte), and
/// the bytes back.
fn loop_timed(lease: Handle, state: u64, expect_us: u64) -> Result<(), String> {
    let rate = if state == 3 { "3.2 Mbaud" } else { "115200" };
    let mut bytes = [0u8; LOOP_BYTES];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = PATTERN[i % PATTERN.len()];
    }
    let sent = sys::clock();
    let taken = sys::uart_send(lease, &bytes).map_err(|e| format!("UART_SEND: {e:?}"))? & 0xffff_ffff;
    if taken != LOOP_BYTES as u64 {
        return Err(format!("UART_SEND took {taken} of {LOOP_BYTES} bytes at {rate}"));
    }
    let until = sent + 50_000_000;
    let mut left_us = None;
    let mut polls = 0u32;
    while sys::clock() < until {
        let w = sys::uart_send(lease, &[]).map_err(|e| format!("UART_SEND state: {e:?}"))?;
        polls += 1;
        if w >> 32 & 1 == 1 {
            left_us = Some((sys::clock() - sent) / 1000);
            break;
        }
    }
    let mut got = [0u8; LOOP_BYTES];
    let mut have = 0;
    let until = now_ms() + 20;
    while have < got.len() && now_ms() < until {
        have += sys::uart_recv(lease, &mut got[have..]).map_err(|e| format!("UART_RECV: {e:?}"))?;
    }
    match left_us {
        Some(us) => println!("btcheck: loopback {rate}: {LOOP_BYTES} bytes left in {us} us ({expect_us} expected), {polls} polls, {have} back"),
        None => println!("btcheck: loopback {rate}: {LOOP_BYTES} bytes not gone in 50 ms, {have} back"),
    }
    if have != got.len() || got != bytes {
        return Err(format!("{rate}: {have} of {LOOP_BYTES} bytes back{}", if have == got.len() { ", differing" } else { "" }));
    }
    Ok(())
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
/// With `version_only`, the start-up stops once the version is read: no baud
/// switch, no download, the power-off byte only.
fn controller(
    lease: Handle,
    patch: &'static [u8],
    nvm: &mut [u8],
    v: &mut Verdict,
    version_only: bool,
    baud_wait_us: u64,
) -> bool {
    let uart = Uart::new(lease);
    let config = Config {
        reply_timeout_ms: START_REPLY_MS,
        patch_product: 0x000a,
        patch_version: None,
        baud_settle_us: baud_wait_us,
    };
    if !version_only {
        println!("btcheck: baud wait {baud_wait_us} us");
    }
    let mut s = Startup::new(uart, config);
    let begin = now_ms();
    let deadline = begin + START_BUDGET_MS;
    let mut nvm = Some(nvm);
    let mut version_ms = None;
    // Counters when the version reply came: errors before it belong to the
    // chip's power-up, after it to the link.
    let mut baseline = None;
    let mut started = false;
    let mut versioned = false;
    let mut baud_timeout = false;
    loop {
        if now_ms() > deadline {
            let st = s.link().stats();
            println!(
                "btcheck: start-up over {START_BUDGET_MS} ms; {} bytes sent, {} in, {} junk",
                st.bytes_sent, st.bytes_received, st.skipped
            );
            let u = s.port();
            if u.look(STOPPED).is_err() {
                u.print_refusal();
            }
            u.print_looks("at the time limit");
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
                if version_only {
                    println!("btcheck: baud stage skipped (bt-baud=115200): no switch, no download");
                    versioned = true;
                    break;
                }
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
                    E::Config => "config",
                    E::CommandStatus { .. } => "vendor command",
                    E::ResetStatus(_) => "HCI reset",
                    E::Port(_) => "uart",
                };
                println!("btcheck: start-up failed at {stage}: {e:?}");
                let st = s.link().stats();
                println!(
                    "btcheck: receiver dropped {} stale, {} junk bytes ({} times), last {:?}",
                    s.stale_bytes(),
                    st.skipped,
                    st.framing_errors,
                    s.link().last_drop()
                );
                let u = s.port();
                u.print_refusal();
                if matches!(e, E::Timeout(Stage::Baud)) {
                    u.linger(LINGER_MS);
                }
                if u.look(STOPPED).is_err() {
                    u.print_refusal();
                }
                u.print_looks(if matches!(e, E::Timeout(Stage::Version)) { "after the version timeout" } else { "at the failure" });
                v.fail(stage);
                baud_timeout = matches!(e, E::Timeout(Stage::Baud));
                break;
            }
        }
    }
    if started && let Some(r) = s.report() {
        s.port().print_baud_short(r.stale_bytes, r.skipped);
        // UART errors from here on fail the run; those at the power bytes and the switch do not.
        baseline = s.port().patch_counters.or(baseline);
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
    if baud_timeout {
        probe_rates(&mut link);
    }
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
            println!("btcheck: UART errors after the baud reply (or counters unread)");
            v.fail("uart errors");
        }
        let c = link.ibs().counters();
        let st = link.stats();
        println!(
            "btcheck: ibs sent wake/ack/sleep {}/{}/{} got {}/{}/{}; rx {} bytes, {} skipped ({} times)",
            c.sent_wakes,
            c.sent_wake_acks,
            c.sent_sleeps,
            c.received_wakes,
            c.received_wake_acks,
            c.received_sleeps,
            st.bytes_received,
            st.skipped,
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
    if version_only {
        return versioned && v.first.is_none();
    }
    started && ready && v.first.is_none()
}

/// After the baud switch timed out (and LINGER_MS more of reading): the
/// version query once at 3.2 Mbaud (the line as left) and once at 115200 with
/// flow, each waiting PROBE_MS for a vendor event. One line per query says
/// whether it was answered, with the bytes it brought and the error counters
/// it added. Separates a controller still at 115200, one at 3.2 Mbaud whose
/// first answer was lost, and a host 3.2 Mbaud that the controller cannot
/// hear.
fn probe_rates(link: &mut Link<Uart>) {
    link.port().tracing = false;
    for line in [Line::Run3200000Flow, Line::Init115200Flow] {
        let rate = if line == Line::Run3200000Flow { "3.2 Mbaud" } else { "115200" };
        let u = link.port();
        if u.line != Some(line) && u.set_line(line).is_err() {
            u.print_refusal();
            return;
        }
        let before = sys::uart_counters(u.lease).ok();
        link.flush();
        if link.discard_input().is_err() {
            link.port().print_refusal();
            return;
        }
        link.port().capture = Some(Capture::new());
        if link.send_command(EDL_PATCH_CMD_OPCODE, &[EDL_PATCH_VER_REQ_CMD]).is_err() {
            link.port().print_refusal();
            return;
        }
        let until = now_ms() + PROBE_MS;
        let mut answered = false;
        while !answered && now_ms() < until {
            match link.poll() {
                Ok(Some(p)) => answered = p.kind == PacketType::Event && p.bytes.first() == Some(&HCI_EV_VENDOR),
                Ok(None) => sys::yield_now(),
                Err(_) => {
                    link.port().print_refusal();
                    return;
                }
            }
        }
        let u = link.port();
        let after = sys::uart_counters(u.lease).ok();
        let added = match (before.map(counters), after.map(counters)) {
            (Some([_, f0, b0, _]), Some([_, f1, b1, _])) => format!("framing +{} break +{}", f1 - f0, b1 - b0),
            _ => String::from("counters refused"),
        };
        let c = u.capture.take().unwrap_or(Capture::new());
        println!(
            "btcheck: version query at {rate}: {}, {} bytes, {added}",
            if answered { "answered" } else { "no answer" },
            c.total
        );
        c.print_hex();
    }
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
