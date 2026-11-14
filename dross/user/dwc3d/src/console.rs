//! The console: text from a source to the host over the ACM data endpoint, once a host program has the port open. On dross the
//! source is the kernel log (`LOG_READ`), which holds every program's lines, so any image that runs this driver carries its log
//! to the host as well as to the screen.
use crate::descriptors::Class;
use crate::gadget::Driver;
use crate::{Bus, layout};
use alloc::vec::Vec;
use dma_memory::DmaMemory;

/// Up to this much per bulk transfer: one short of a buffer, so a full chunk never ends on a packet boundary.
const CHUNK: usize = layout::FRAME_BUFFER - 1;

/// Whole lines, oldest first.
pub trait Source {
    /// Appends the next line to `out`; false if there is none yet.
    fn next(&mut self, out: &mut Vec<u8>) -> bool;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Bytes handed to the controller for the host.
    pub sent: u64,
    /// Bytes the host sent, which nothing reads yet.
    pub received: u64,
}

/// The one thing the host can ask for over the console, a restart: one of these lines, alone. Anything else it
/// sends is counted and dropped.
pub const RESTART: &[u8] = b"dross: restart";
/// A restart that stops in the bootloader (the phone's fastboot screen).
pub const RESTART_BOOTLOADER: &[u8] = b"dross: restart bootloader";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    Normal,
    Bootloader,
}

pub struct Console {
    pending: Vec<u8>,
    received: Vec<u8>,
    /// The line the host is sending, up to the request's length and one more.
    line: Vec<u8>,
    /// The restart the host asked for, the latest if more than one.
    pub restart: Option<Restart>,
    pub totals: Totals,
}

impl Console {
    pub fn new() -> Console {
        Console { pending: Vec::new(), received: Vec::new(), line: Vec::new(), restart: None, totals: Totals::default() }
    }

    /// Moves what the source has and the ring has room for. True if anything moved either way.
    pub fn poll<B: Bus, D: DmaMemory>(&mut self, driver: &mut Driver<B, D>, source: &mut impl Source) -> bool {
        let mut moved = false;
        while driver.receive(Class::Acm, &mut self.received).is_some() {
            self.totals.received += self.received.len() as u64;
            self.hear();
            moved = true;
        }
        if driver.console_open() {
            loop {
                while self.pending.len() < CHUNK && source.next(&mut self.pending) {}
                if self.pending.is_empty() {
                    break;
                }
                let length = self.pending.len().min(CHUNK);
                if !driver.can_send(Class::Acm, length) {
                    break;
                }
                driver.send(Class::Acm, &self.pending[..length]);
                self.pending.drain(..length);
                self.totals.sent += length as u64;
                moved = true;
            }
        }
        if moved {
            driver.commit();
        }
        moved
    }

    /// Looks for the request in what the host just sent: a whole line, ended by a newline, and nothing else on it.
    fn hear(&mut self) {
        for &byte in &self.received {
            match byte {
                b'\n' | b'\r' => {
                    if self.line == RESTART {
                        self.restart = Some(Restart::Normal);
                    } else if self.line == RESTART_BOOTLOADER {
                        self.restart = Some(Restart::Bootloader);
                    }
                    self.line.clear();
                }
                // A longer line can't be a request: keep one byte too many, so it never matches.
                _ if self.line.len() <= RESTART_BOOTLOADER.len() => self.line.push(byte),
                _ => {}
            }
        }
    }

    /// Whether everything taken from the source has gone to the controller.
    pub fn drained(&self) -> bool {
        self.pending.is_empty()
    }
}

/// A kernel log record ("6,SEQ,USEC,-;MESSAGE\n", Linux's /dev/kmsg format, which `LOG_READ` returns) as dmesg prints it:
/// "[    12.345678] MESSAGE\n". Anything else passes through as it is.
pub fn kmsg_line(record: &[u8], out: &mut Vec<u8>) {
    let parsed = (|| {
        let semicolon = record.iter().position(|&b| b == b';')?;
        let mut fields = record[..semicolon].split(|&b| b == b',');
        let (_level, _seq, usec) = (fields.next()?, fields.next()?, fields.next()?);
        let usec: u64 = core::str::from_utf8(usec).ok()?.parse().ok()?;
        Some((usec, &record[semicolon + 1..]))
    })();
    match parsed {
        Some((usec, message)) => {
            use core::fmt::Write;
            struct Bytes<'a>(&'a mut Vec<u8>);
            impl Write for Bytes<'_> {
                fn write_str(&mut self, s: &str) -> core::fmt::Result {
                    self.0.extend_from_slice(s.as_bytes());
                    Ok(())
                }
            }
            let _ = write!(Bytes(out), "[{:5}.{:06}] ", usec / 1_000_000, usec % 1_000_000);
            out.extend_from_slice(message);
        }
        None => out.extend_from_slice(record),
    }
    if out.last() != Some(&b'\n') {
        out.push(b'\n');
    }
}

/// How long after Run/Stop a side check (`ufs-check`) waits for the host to open the console before it runs anyway.
pub const SIDE_CHECK_FALLBACK_MS: u64 = 4000;

/// A side check runs once, after the console is up: when the host has opened it, so its lines stream live, or, if the
/// host never opens it, `SIDE_CHECK_FALLBACK_MS` after Run/Stop, so the lines are at least in the kernel log.
/// Never before Run/Stop: with the check before the console, a failure in the check would leave no output at all.
pub fn side_check_due(done: bool, running: bool, opened: bool, since_running_ms: u64) -> bool {
    !done && running && (opened || since_running_ms >= SIDE_CHECK_FALLBACK_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_side_check_waits_for_the_console_and_runs_once() {
        assert!(!side_check_due(false, false, false, 10_000), "not before Run/Stop");
        assert!(!side_check_due(false, true, false, 100), "not before the host or the fallback");
        assert!(side_check_due(false, true, true, 100), "as soon as the host opens the console");
        assert!(side_check_due(false, true, false, SIDE_CHECK_FALLBACK_MS), "or at the fallback");
        assert!(!side_check_due(true, true, true, 10_000), "once");
    }

    #[test]
    fn kernel_records_read_as_dmesg_lines() {
        let mut out = Vec::new();
        kmsg_line(b"6,41,12345678,-;dwc3d: usb: configured\n", &mut out);
        kmsg_line(b"6,42,7,-;a;b\n", &mut out);
        kmsg_line(b"no header", &mut out);
        assert_eq!(out, b"[   12.345678] dwc3d: usb: configured\n[    0.000007] a;b\nno header\n");
    }
}

impl Default for Console {
    fn default() -> Console {
        Console::new()
    }
}
