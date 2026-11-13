//! The phone's side of both Bluetooth programs, btcheck and btd: the kernel-owned UART of engine 6
//! as qca-bt's [`Port`] (UART_LINE, UART_SEND, UART_RECV, with notes for a failure report), the
//! firmware modules and the kernel's entropy. Each program uses part of it.
#![allow(dead_code)]
use alloc::{format, string::String};
use dross_rt::{Error, Handle, abi::vm, bootstrap::Bootstrap, println, sys};
use qca_bt::{
    port::{Line, Port},
    vendor::{POWER_ON_PULSE, QCA_BAUDRATE_3200000, baud_frame},
};

/// UART_ATTACH result bits, as kernel qcom_bt_uart.rs defines them.
pub const HANDOFF_OK: u64 = 1 << 9;
pub const PASS: u64 = 1 << 10;
pub const ATTACHED_PORT: u64 = 1 << 11;
/// Bytes kept for a failure report.
const CAPTURE: usize = 128;
/// UART_SEND state word: bit 32 transmitter idle, 33 TX FIFO empty, 34 RX
/// and 35 CTS as the engine sees them; bits 39:36 the pad levels of GPIO45
/// CTS, 46 RTS, 47 TX, 48 RX (kernel qcom_bt_uart.rs send_word).
const RX: u32 = 34;
const CTS: u32 = 35;

pub fn now_ms() -> u64 {
    sys::clock() / 1_000_000
}

/// A boot module mapped read-only, cut to the length init.conf names.
pub fn module(boot: &Bootstrap, name: &str, key: &str) -> Result<&'static [u8], &'static str> {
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

fn bit(word: u64, at: u32) -> u64 {
    word >> at & 1
}
/// Counters word of UART_RECV: (overrun, framing, break, parity).
pub fn counters(word: u64) -> [u64; 4] {
    [word & 0xffff, word >> 16 & 0xffff, word >> 32 & 0xffff, word >> 48 & 0xff]
}
/// Error counters added from `from` to `to`.
pub fn added(from: Option<u64>, to: Option<u64>) -> String {
    match (from.map(counters), to.map(counters)) {
        (Some([o0, f0, b0, p0]), Some([o1, f1, b1, p1])) => {
            format!("overrun +{} framing +{} break +{} parity +{}", o1 - o0, f1 - f0, b1 - b0, p1 - p0)
        }
        _ => String::from("counters refused"),
    }
}

/// The first CAPTURE bytes received from a point on, how many in all, and
/// when the first came.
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
            println!("  {:3}-{:3}: {line}", i * 32, i * 32 + chunk.len() - 1);
        }
    }
}

/// The kernel-owned UART as qca-bt sees it. Records when the power-on byte
/// left, the bytes received, the baud switch's times and counters, and the
/// last refused call.
pub struct Uart {
    pub lease: Handle,
    line: Option<Line>,
    pub pulse_ms: Option<u64>,
    rx_bytes: u64,
    /// From the first byte; restarted at the baud command.
    capture: Capture,
    baud_sent_ns: Option<u64>,
    /// Counters as the baud command was sent.
    baud_counters: Option<u64>,
    /// When the transmitter was first seen empty after the baud command.
    baud_left_ns: Option<u64>,
    /// When the change to 3.2 Mbaud was asked and when it was done.
    switch: Option<(u64, u64)>,
    /// The first send after the change (the patch) and the counters then.
    patch_ns: Option<u64>,
    pub patch_counters: Option<u64>,
    /// The last call the kernel refused and its error.
    refused: Option<(&'static str, Error)>,
}
const LINE_CALLS: [&str; 4] =
    ["UART_LINE 2400 no flow", "UART_LINE 115200 no flow", "UART_LINE 115200 flow", "UART_LINE 3200000 flow"];
impl Uart {
    pub fn new(lease: Handle) -> Self {
        Self {
            lease,
            line: None,
            pulse_ms: None,
            rx_bytes: 0,
            capture: Capture::new(),
            baud_sent_ns: None,
            baud_counters: None,
            baud_left_ns: None,
            switch: None,
            patch_ns: None,
            patch_counters: None,
            refused: None,
        }
    }
    /// The notes cleared for another start-up on the same port (btd powers on again).
    pub fn fresh(&mut self) {
        let line = self.line;
        *self = Self { line, ..Self::new(self.lease) };
    }
    /// The baud switch in one line, for a run that got through it.
    pub fn print_baud_short(&self, stale: usize, skipped: u64) {
        let (Some((asked, at)), Some(patch), Some(sent)) = (self.switch, self.patch_ns, self.baud_sent_ns) else { return };
        println!(
            "3.2 Mbaud {} us after the baud command left, patch {} us after that; dropped {stale} stale, {skipped} junk bytes; errors {}",
            asked.saturating_sub(self.baud_left_ns.unwrap_or(sent)) / 1000,
            patch.saturating_sub(at) / 1000,
            added(self.baud_counters, self.patch_counters)
        );
    }
    /// Where start-up stopped: the line, the bytes received and, once the
    /// baud command was sent, its times and the errors since. The RX FIFO is
    /// drained first.
    pub fn print_stop(&mut self, at: &str) {
        let mut scratch = [0u8; 64];
        for _ in 0..16 {
            match self.recv(&mut scratch) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => {
                    self.print_refusal();
                    break;
                }
            }
        }
        let now = sys::uart_counters(self.lease).ok();
        match self.state() {
            Ok(w) => println!(
                "{at}: cts {} rx {}, pins cts/rts/tx/rx {}{}{}{}, tx {}, {} bytes in, {}",
                bit(w, CTS),
                bit(w, RX),
                bit(w, 36),
                bit(w, 37),
                bit(w, 38),
                bit(w, 39),
                if w >> 32 & 3 == 3 { "empty" } else { "busy" },
                self.rx_bytes,
                match now.map(counters) {
                    Some([o, f, b, p]) => format!("overrun {o} framing {f} break {b} parity {p}"),
                    None => String::from("counters refused"),
                }
            ),
            Err(_) => self.print_refusal(),
        }
        let c = &self.capture;
        let Some(sent) = self.baud_sent_ns else {
            println!("{} bytes received", c.total);
            c.print_hex();
            return;
        };
        let left = match self.baud_left_ns {
            Some(t) => format!("left {} us after its send", (t - sent) / 1000),
            None => String::from("never seen leaving"),
        };
        let switch = match self.switch {
            Some((asked, done)) => {
                format!("3.2 Mbaud asked {} us after the send, done {} us later", (asked - sent) / 1000, (done - asked) / 1000)
            }
            None => String::from("3.2 Mbaud not reached"),
        };
        println!("baud command {left}; {switch}; errors since the command: {}", added(self.baud_counters, now));
        match (c.first_ns, self.switch) {
            (Some(t), Some((_, done))) if t >= done => {
                println!("{} bytes after the baud command, first {} us after the switch", c.total, (t - done) / 1000)
            }
            (Some(t), Some((_, done))) => {
                println!("{} bytes after the baud command, first {} us before the switch", c.total, (done - t) / 1000)
            }
            _ => println!("{} bytes after the baud command", c.total),
        }
        c.print_hex();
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
    pub fn print_refusal(&self) {
        if let Some((call, e)) = self.refused {
            println!("refused by {call}: {e:?}");
        }
    }
}
impl Port for Uart {
    type Error = Error;
    fn send(&mut self, bytes: &[u8]) -> Result<usize, Error> {
        let pulse = self.pulse_ms.is_none() && self.line == Some(Line::Init115200NoFlow) && bytes == [POWER_ON_PULSE];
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
        if pulse && taken == 1 {
            self.pulse_ms = Some(now_ms());
        }
        if baud {
            self.baud_sent_ns = Some(sent_ns);
            self.capture = Capture::new();
        } else if patch {
            self.patch_ns = Some(sent_ns);
        }
        Ok(taken)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        let r = sys::uart_recv(self.lease, buf);
        let n = self.check("UART_RECV", r)?;
        self.rx_bytes += n as u64;
        self.capture.push(&buf[..n]);
        Ok(n)
    }
    fn set_line(&mut self, line: Line) -> Result<(), Error> {
        let state = match line {
            Line::Boot2400NoFlow => 0,
            Line::Init115200NoFlow => 1,
            Line::Init115200Flow => 2,
            Line::Run3200000Flow => 3,
        };
        let switching = line == Line::Run3200000Flow && self.switch.is_none() && self.baud_sent_ns.is_some();
        let asked_ns = sys::clock();
        // The kernel refuses a line change while a byte is still leaving;
        // give the transmitter up to 5 ms, then ask once more.
        let mut r = sys::uart_line(self.lease, state);
        if let Err(Error::Busy) = r {
            let until = now_ms() + 5;
            while self.state()? >> 32 & 1 != 1 && now_ms() < until {
                sys::yield_now();
            }
            r = sys::uart_line(self.lease, state);
        }
        self.check(LINE_CALLS[state as usize], r)?;
        if switching {
            self.switch = Some((asked_ns, sys::clock()));
        }
        self.line = Some(line);
        Ok(())
    }
    fn tx_empty(&mut self) -> Result<bool, Error> {
        let empty = self.state()? >> 32 & 3 == 3;
        if empty && self.baud_sent_ns.is_some() && self.baud_left_ns.is_none() {
            self.baud_left_ns = Some(sys::clock());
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
/// Kernel entropy, waiting up to 100 ms for the boot seed.
pub fn entropy(out: &mut [u8]) -> bool {
    let until = now_ms() + 100;
    loop {
        match sys::random(out) {
            Ok(()) => return true,
            Err(Error::ShouldWait) if now_ms() < until => sys::yield_now(),
            Err(_) => return false,
        }
    }
}
