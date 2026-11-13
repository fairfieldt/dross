//! Bluetooth phone checker (phone/plans/bluetooth.md): one finite stage per
//! boot, chosen in init.conf with `%btcheck-stage=N`. Stages 3 and 4 are built:
//!
//! Stage 3: acquire the Bluetooth power profile 8 (clock votes, the L7A, L17A
//! and L25A rails, rfclka2) from `resource/qcom-bt-power`; UART_ATTACH; the
//! WCN3990 start-up of driver/qca-bt over UART_LINE/SEND/RECV (power-off and
//! power-on bytes, version query, baud switch to 3.2 Mbaud, patch and NVM
//! download, HCI_Reset); then driver/bt-host's start-up (HCI_Reset,
//! Read_Local_Version, Read_BD_ADDR, Read_Buffer_Size, LE_Read_Buffer_Size,
//! the two event masks). Nothing here scans, advertises or connects; no
//! address is printed. Last, the pre-shutdown command and the power-off byte,
//! so Android finds the chip idle.
//!
//! A working run prints (the kernel prefixes each line with `btcheck: `) the
//! version, one line for the baud switch, the timings, the HCI and LE buffer
//! lines, the time to HCI ready, the IBS and receive counters, the shutdown,
//! the UART error counters and `stage 3 PASS`. UART errors before the patch
//! began (the power bytes, the line changes) do not fail the run; errors after
//! it do.
//!
//! A failed start-up also prints, once: the step and error; the bytes the
//! receiver dropped; the last UART call the kernel refused; the line where it
//! stopped (CTS and RX as the engine sees them, the pad levels of the CTS,
//! RTS, TX and RX pins, transmitter state, bytes received, error counters);
//! and the bytes received (up to 128; from the baud command on once it was
//! sent) in hex, with when the baud command left, when the line went to 3.2
//! Mbaud and the errors since the command. These found the RTS never asserted
//! (bt-stage3-5) and the baud reply lost to a leftover event (bt-stage3-9).
//!
//! ```text
//! check-timeout 10000
//! native-check btcheck 0 @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %btcheck-stage=3 %bt-patch-bytes=217676 %bt-nvm-bytes=4619
//! sleep 5000
//! reboot
//! ```
//!
//! Stage 4 is the Bluetooth owner (phone/bt-owner), plan stage 6: the same
//! power, attach and qca-bt start-up as stage 3; then, instead of bt-host's
//! bare start-up, bluetooth-control's service over bt-host on the qca-bt link:
//! power on (the host's start-up and a random static address from the
//! kernel's entropy), one passive LE-only Discover of 5 s, SetPower(false);
//! then the same shutdown. Receive only: no scan request, inquiry,
//! advertising or connection; any other command is refused and fails the run.
//! It prints the counts only (advertising reports, distinct devices, RSSI
//! min/median/max over the reports with the median to 5 dB, reports without
//! RSSI), as discovery counts them, never an address, name or advertising
//! data, and ends with the two acceptance lines `BT-ACCEPT PASS ready=NNNNms
//! reports=R devices=D` and `BT-ACCEPT rssi=A/B/C overrun=0 framing=F`, or
//! `BT-ACCEPT FAIL at STEP` (bt_owner::Accept). init.conf as stage 3's with
//! `%btcheck-stage=4`.
//!
//! Stage 5 is the same owner serving `bluetooth/control` through the broker
//! (bt_owner::Serve) to a client in another process: it registers on the
//! broker admin connection `services` before touching the chip, starts the
//! host with the radio off and answers the client's requests (Describe,
//! Status, SetPower, a passive LE-only Discover; Pair, Confirm, Connect and
//! Disconnect are refused with Denied). It ends when the client has
//! discovered, powered off and gone, or 8.5 s after the first UART byte,
//! powering off itself, then shuts the chip down as stage 3. It requires the
//! client's pair and connect to have been refused, and ends `stage 5 PASS`.
//!
//! ```text
//! check-timeout 12000
//! channel btadmin
//! channel btview
//! broker @btadmin=admin/bluetooth @btview=view/check %rules/check=bluetooth/control:bluetooth
//! native btclient @btview=view %mode=counts
//! native-check btcheck 0 @btadmin=services @resource/qcom-bt-power=resource/qcom-bt-power ... %btcheck-stage=5 ...
//! sleep 1000
//! reboot
//! ```
//!
//! (`btclient` is `bluetooth-control-check` packed under a shorter name.)
//!
//! Build from `dross/`:
//! `cargo build --locked --offline --release --manifest-path phone/btcheck/Cargo.toml
//! --target aarch64-unknown-none`, then `python3 rv64/module.py` on the ELF.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use bt_host::{Host, HostEvent, hci::PacketType as HciType};
use bt_owner::Env;
use dross_rt::{Error, Handle, abi::vm, bootstrap::Bootstrap, owned::OwnedHandle, println, sys};
use oscar_bluetooth_control::{
    server::Server,
    service::{Backend, Controller},
};
use qca_bt::{
    h4::PacketType,
    link::{Link, LinkError},
    port::{Line, Port},
    startup::{Config, Shutdown, Stage, Startup, Step},
    vendor::{POWER_ON_PULSE, QCA_BAUDRATE_3200000, baud_frame},
};
dross_rt::main!(main);

/// UART_ATTACH result bits, as kernel qcom_bt_uart.rs defines them.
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
/// Bytes kept for a failure report.
const CAPTURE: usize = 128;
/// UART_SEND state word: bit 32 transmitter idle, 33 TX FIFO empty, 34 RX
/// and 35 CTS as the engine sees them; bits 39:36 the pad levels of GPIO45
/// CTS, 46 RTS, 47 TX, 48 RX (kernel qcom_bt_uart.rs send_word).
const RX: u32 = 34;
const CTS: u32 = 35;

fn now_ms() -> u64 {
    sys::clock() / 1_000_000
}

fn main(handle: Handle) -> i32 {
    let code = match Bootstrap::read(handle) {
        Ok(boot) => match boot.value_u64("btcheck-stage") {
            Some(n @ 3..=5) => stage(&boot, n),
            Some(n) => {
                println!("stage {n} is not built");
                1
            }
            None => {
                println!("no btcheck-stage value");
                1
            }
        },
        Err(e) => {
            println!("bootstrap refused {e:?}");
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

fn bit(word: u64, at: u32) -> u64 {
    word >> at & 1
}
/// Counters word of UART_RECV: (overrun, framing, break, parity).
fn counters(word: u64) -> [u64; 4] {
    [word & 0xffff, word >> 16 & 0xffff, word >> 32 & 0xffff, word >> 48 & 0xff]
}
/// Error counters added from `from` to `to`.
fn added(from: Option<u64>, to: Option<u64>) -> String {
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
struct Uart {
    lease: Handle,
    line: Option<Line>,
    pulse_ms: Option<u64>,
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
    /// The baud switch in one line, for a run that got through it.
    fn print_baud_short(&self, stale: usize, skipped: u64) {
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
    fn print_stop(&mut self, at: &str) {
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
    fn print_refusal(&self) {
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

fn stage(boot: &Bootstrap, n: u64) -> i32 {
    let mut v = Verdict { first: None };
    let Some(authority) = boot.handle("resource/qcom-bt-power") else {
        println!("stage {n} FAIL at power: no resource/qcom-bt-power");
        return 1;
    };
    let (patch, nvm) = match (
        module(boot, "firmware/crbtfw21", "bt-patch-bytes"),
        module(boot, "firmware/crnv21", "bt-nvm-bytes"),
    ) {
        (Ok(p), Ok(m)) => (p, m),
        (Err(e), _) | (_, Err(e)) => {
            println!("stage {n} FAIL at firmware: {e}");
            return 1;
        }
    };
    // The TLV header's length must cover exactly the module's named length.
    if patch.len() < 4 || (u32::from_le_bytes([patch[0], patch[1], patch[2], patch[3]]) >> 8) as usize + 4 != patch.len() {
        println!("stage {n} FAIL at firmware: patch length differs from its TLV header");
        return 1;
    }
    let mut nvm: Vec<u8> = nvm.to_vec();
    // Stage 5 serves bluetooth/control on the broker admin connection init.conf grants as
    // `services`; registered before the chip is touched, so a client can connect while it starts.
    let server = if n == 5 {
        let Some(services) = boot.handle("services") else {
            println!("stage {n} FAIL at services: no broker admin connection");
            return 1;
        };
        // SAFETY: the bootstrap's handle, used only here.
        match Server::register(unsafe { OwnedHandle::from_raw(services) }) {
            Ok(server) => Some(server),
            Err(e) => {
                println!("stage {n} FAIL at services: bluetooth/control not registered: {e:?}");
                return 1;
            }
        }
    } else {
        None
    };
    let lease = match sys::platform_power_acquire(authority) {
        Ok(lease) => lease,
        Err(e) => {
            println!("stage {n} FAIL at power: {e:?}");
            return 1;
        }
    };
    // The kernel prints the attach line, or the inventory and why it refused.
    match sys::uart_attach(lease) {
        Ok(word) if word & ATTACHED_PORT != 0 => {}
        Ok(word) => {
            println!(
                "stage {n} FAIL at attach: word {word:x} (inventory {}, engine {})",
                if word & PASS != 0 { "ok" } else { "failed" },
                if word & HANDOFF_OK != 0 { "idle" } else { "refused" }
            );
            return 1;
        }
        Err(e) => {
            println!("stage {n} FAIL at attach: {e:?}");
            return 1;
        }
    }
    let (ok, owner) = controller(lease, patch, &mut nvm, &mut v, n, server);
    let uart = sys::uart_counters(lease);
    match uart {
        Ok(word) => {
            let [overrun, framing, brk, parity] = counters(word);
            println!(
                "uart overrun {overrun} framing {framing} break {brk} parity {parity} cancelled {}{}",
                word >> 56 & 0x7f,
                if word >> 63 != 0 { ", port poisoned" } else { "" }
            );
        }
        Err(e) => println!("uart counters refused {e:?}"),
    }
    let failed = match (ok, v.first) {
        (true, None) => None,
        (_, first) => Some(first.unwrap_or("controller")),
    };
    if n == 4 {
        // The acceptance batch reads these off the last frame (plan section 7, acceptance runs).
        let counts = uart.ok().map(counters);
        let accept = bt_owner::Accept {
            failed,
            ready_ms: owner.as_ref().and_then(|o| o.ready_ms),
            summary: owner.as_ref().and_then(|o| o.summary),
            overrun: counts.map(|c| c[0]),
            framing: counts.map(|c| c[1]),
        };
        for line in accept.lines() {
            println!("{line}");
        }
        return if accept.passed() { 0 } else { 1 };
    }
    match failed {
        None => {
            println!("stage {n} PASS");
            0
        }
        Some(step) => {
            println!("stage {n} FAIL at {step}");
            1
        }
    }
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

/// Start-up, then host start-up (stage 3) or the owner (stage 4 drives it, stage 5 serves
/// `server`'s clients), shutdown. False on any failure (recorded in `v`); the owner's outcome.
fn controller(
    lease: Handle,
    patch: &'static [u8],
    nvm: &mut [u8],
    v: &mut Verdict,
    stage: u64,
    server: Option<Server>,
) -> (bool, Option<bt_owner::Outcome>) {
    let config = Config { reply_timeout_ms: START_REPLY_MS, patch_product: 0x000a, patch_version: None };
    let mut s = Startup::new(Uart::new(lease), config);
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
            let st = s.link().stats();
            println!(
                "start-up over {START_BUDGET_MS} ms; {} bytes sent, {} in, {} junk",
                st.bytes_sent, st.bytes_received, st.skipped
            );
            s.port().print_stop("at the time limit");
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
                    "version product {:08x} patch {:04x} rom {:04x} soc {:08x}, {} ms after 0xFC",
                    ver.product_id,
                    ver.patch_ver,
                    ver.rom_ver,
                    ver.soc_id,
                    version_ms.unwrap_or(from) - from
                );
                if names.patch.file() != "crbtfw21.tlv" || names.nvm.file() != "crnv21.bin" {
                    println!("controller asks {} and {}; only crbtfw21/crnv21 are packed", names.patch.file(), names.nvm.file());
                    v.fail("files");
                    break;
                }
                if let Err(e) = s.provide_files(patch, nvm.take().unwrap()) {
                    println!("files refused {e:?}");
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
                println!("start-up failed at {stage}: {e:?}");
                let st = s.link().stats();
                println!(
                    "receiver dropped {} stale, {} junk bytes ({} times), last {:?}",
                    s.stale_bytes(),
                    st.skipped,
                    st.framing_errors,
                    s.link().last_drop()
                );
                let u = s.port();
                u.print_refusal();
                u.print_stop("at the failure");
                v.fail(stage);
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
            "baud switch {} ms; patch {} segments in {} ms; nvm {} segments in {} ms; reset {} ms",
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
    let mut owner = None;
    if started && stage >= 4 {
        let out = if stage == 4 {
            bt_owner::run(&mut link, entropy, &mut Owner { server: None }, begin * 1000)
        } else {
            bt_owner::Serve::new(&mut link, entropy, begin * 1000).run(&mut Owner { server })
        };
        if out.link.error.is_some() {
            link.port().print_refusal();
        }
        match out.failed {
            // Stage 5's client asks to pair and to connect; both must have been refused.
            None if stage == 5 && out.denied < 2 => {
                println!("client asked {} refused requests, not pair and connect", out.denied);
                v.fail("refusals");
            }
            None => ready = true,
            Some(step) => v.fail(step),
        }
        owner = Some(out);
    } else if started {
        match host(&mut link, deadline) {
            Ok(()) => {
                ready = true;
                println!("HCI ready {} ms after the first UART byte", now_ms() - begin);
            }
            Err(step) => v.fail(step),
        }
    }
    if started {
        let after = sys::uart_counters(lease).ok();
        if after.is_none() || baseline.is_none() || after.map(counters) != baseline.map(counters) {
            println!("UART errors after the baud reply (or counters unread)");
            v.fail("uart errors");
        }
        let c = link.ibs().counters();
        let st = link.stats();
        println!(
            "ibs sent wake/ack/sleep {}/{}/{} got {}/{}/{}; rx {} bytes, {} skipped ({} times)",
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
                println!("shutdown failed {e:?}");
                sd.port().print_refusal();
                break None;
            }
        }
    };
    match off {
        Some(r) => println!(
            "shutdown: pre-shutdown {}, power-off byte {}",
            if !started { "skipped" } else if r.pre_shutdown_answered { "answered" } else { "unanswered" },
            if r.pulse_sent { "sent" } else { "NOT sent" }
        ),
        None => {
            println!("shutdown did not finish");
            v.fail("shutdown");
        }
    }
    (started && ready && v.first.is_none(), owner)
}

/// Kernel entropy, waiting up to 100 ms for the boot seed.
fn entropy(out: &mut [u8]) -> bool {
    let until = now_ms() + 100;
    loop {
        match sys::random(out) {
            Ok(()) => return true,
            Err(Error::ShouldWait) if now_ms() < until => sys::yield_now(),
            Err(_) => return false,
        }
    }
}

/// The owner loop's side here: yield while idle, print, and in stage 5
/// answer bluetooth/control's clients.
struct Owner {
    server: Option<Server>,
}
impl Env<Uart> for Owner {
    fn idle(&mut self, _: &mut Uart) {
        sys::yield_now();
    }
    fn line(&mut self, text: &str) {
        println!("{text}");
    }
    fn serve<B: Backend>(&mut self, controller: &mut Controller<B>) -> usize {
        match &mut self.server {
            Some(server) => {
                server.poll(controller);
                server.clients()
            }
            None => 0,
        }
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
            println!("host start-up over budget");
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
                    println!("host send failed {e:?}");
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
                println!("host receive failed {e:?}");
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
                        "HCI {} rev {:04x}, LMP {} sub {:04x}, manufacturer {:04x}",
                        ver.hci_version, ver.hci_subversion, ver.lmp_version, ver.lmp_subversion, ver.company_id
                    );
                    println!(
                        "LE ACL {} bytes x {}{}",
                        info.le_buffer.acl_length,
                        info.le_buffer.acl_packets,
                        if info.shared_buffers { " (shared buffers)" } else { "" }
                    );
                    return Ok(());
                }
                HostEvent::Failed(f) => {
                    println!("host start-up failed at {:?}: {:?}", f.step, f.kind);
                    return Err("host start-up");
                }
                _ => {}
            }
        }
    }
}
