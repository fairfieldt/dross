//! Experimental one-register cold observation. No readiness or PM endpoint.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use core::fmt::{self, Write};
use deck_acpcheck::pgfsm::{self, Io, Mapping, Probe};
use deck_acpcheck::{Error, Reply, Result, Transport};
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(main);

struct Native {
    active: Handle,
    quiet: Option<Handle>,
    retained: Vec<Handle>,
    map_handle: Option<Handle>,
    map_requested: bool,
    mapping: Option<Mapping>,
    load_attempted: bool,
    writes: u8,
    last_guard: Option<(u8, u16, u8, u32)>,
}
impl Transport for Native {
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn retain_quiet(&mut self) -> Result<()> {
        if self.quiet.is_some() {
            return Err(Error::Transport);
        }
        self.quiet =
            Some(sys::dup(self.active, dross_abi::rights::ALL).map_err(|_| Error::Transport)?);
        Ok(())
    }
    fn exchange(&mut self, request: &[u8; 32], deadline: u64) -> Result<Reply> {
        if self.quiet.is_none() || !pgfsm::request_allowed(request) {
            return Err(Error::Forbidden);
        }
        let pci = if pgfsm::parent::is_request(request) {
            None
        } else {
            dross_rt::pci::Request::decode(request)
        };
        if let Some(r) = pci {
            match r.op {
                dross_rt::pci::op::CONFIG_WRITE => {
                    let expected = match self.writes {
                        0 => 0x400,
                        1 => 0x402,
                        _ => return Err(Error::Stopped),
                    };
                    if r.c != expected {
                        return Err(Error::Forbidden);
                    }
                    self.writes += 1; // Before even an uncertain channel send.
                }
                dross_rt::pci::op::MAP_BAR => {
                    if self.map_requested {
                        return Err(Error::Stopped);
                    }
                    self.map_requested = true;
                }
                _ => (),
            }
        }
        sys::channel_write(self.active, request, &[]).map_err(|_| Error::Transport)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(deck_acpcheck::MAX_REPLY)
            .map_err(|_| Error::Transport)?;
        bytes.resize(deck_acpcheck::MAX_REPLY, 0);
        // Reserve before receive, so every unexpected transferred alias can be
        // retained without a later allocation or any cleanup side effect.
        self.retained
            .try_reserve(16)
            .map_err(|_| Error::Transport)?;
        let mut handles = [Handle(0); 16];
        let (n, count) = sys::channel_read(self.active, &mut bytes, &mut handles, deadline)
            .map_err(|e| {
                if e == dross_abi::Error::TimedOut {
                    Error::Timeout
                } else {
                    Error::Transport
                }
            })?;
        self.retained.extend_from_slice(&handles[..count]);
        self.map_handle = if pci.is_some_and(|r| r.op == dross_rt::pci::op::MAP_BAR) && count == 1 {
            Some(handles[0])
        } else {
            None
        };
        bytes.truncate(n);
        Ok(Reply {
            bytes,
            handles: count,
        })
    }
    fn observed(&mut self, snapshot: u8, offset: u16, width: u8, value: u32) {
        self.last_guard = Some((snapshot, offset, width, value));
    }
}
impl Io for Native {
    fn map_retained_bar0_read_only(&mut self) -> Result<Mapping> {
        if self.mapping.is_some() || !self.map_requested {
            return Err(Error::Stopped);
        }
        let h = self.map_handle.ok_or(Error::Protocol)?;
        if sys::mem_size(h).map_err(|_| Error::Transport)? != deck_acpcheck::BAR_BYTES {
            return Err(Error::Bar);
        }
        let address = sys::vm_map(h, 0, deck_acpcheck::BAR_BYTES, 0, dross_abi::vm::READ)
            .map_err(|_| Error::Transport)?;
        let mapping = Mapping {
            address,
            size: deck_acpcheck::BAR_BYTES,
            read_only: true,
        };
        self.mapping = Some(mapping);
        Ok(mapping)
    }
    fn pgfsm_status_once(&mut self, mapping: Mapping, deadline_ns: u64) -> Result<u32> {
        if self.load_attempted
            || self.writes != 2
            || self.mapping != Some(mapping)
            || !mapping.read_only
            || mapping.address == 0
            || mapping.address & 4095 != 0
            || mapping.size != deck_acpcheck::BAR_BYTES
            || mapping
                .address
                .checked_add(mapping.size)
                .is_none_or(|end| end > dross_abi::USER_TOP)
        {
            return Err(Error::Forbidden);
        }
        self.load_attempted = true;
        log(format_args!(
            "deck-acp-pgfsm: attempting sole1428 status load after three fresh parent/leaf guards; VM_READ; command_attempts{} at{}",
            self.writes,
            sys::clock()
        ));
        // Logging is not outside the experiment budget. No load follows if
        // that console operation exhausted the shared five-second deadline.
        if sys::clock() >= deadline_ns {
            return Err(Error::Timeout);
        }
        // SAFETY: the exact owned BAR0 mapping was bounded, mapped VM_READ,
        // guarded by current D0/MSE/IRQ/config and APR parent receipts. This is
        // the separately reviewed experimental first-status-register context,
        // not a claim that the whole aperture/clock domain is always on.
        Ok(unsafe { deck_acp_pgfsm_status_once(mapping.address) })
    }
}
/// # Safety
/// `base` must be the qualified, retained and read-only mapped ACP BAR0. Only
/// Native::pgfsm_status_once calls this, behind its one-shot and guard checks.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn deck_acp_pgfsm_status_once(base: u64) -> u32 {
    // Linux vg_chip_offset_byte.h:01241428 minus ACP5x base01240000 =1428.
    unsafe { ((base + 0x1428) as *const u32).read_volatile() }
}
/// Console diagnostics use a stack buffer so post-claim error retention cannot
/// fail through an allocation needed merely to report a result. Console is not
/// a checked publication or readiness channel.
fn log(args: fmt::Arguments<'_>) {
    struct Buffer {
        bytes: [u8; 1024],
        len: usize,
    }
    impl Write for Buffer {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let n = s.floor_char_boundary(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut b = Buffer {
        bytes: [0; 1024],
        len: 0,
    };
    let _ = b.write_fmt(args);
    if let Ok(s) = core::str::from_utf8(&b.bytes[..b.len]) {
        sys::log(s);
    }
}
fn retain<T>(probe: Probe<T>) -> ! {
    let _retained = probe;
    sys::log(
        "deck-acp-pgfsm: retaining all PCI/mapping/uncertain capabilities until reset; no ready authority",
    );
    match sys::notify_create() {
        Ok(n) => loop {
            let _ = sys::notify_wait(n, dross_rt::FOREVER);
        },
        Err(_) => loop {
            sys::yield_now();
        },
    }
}
fn main(boot: Handle) -> i32 {
    let b = match Bootstrap::read(boot) {
        Ok(b) => b,
        Err(e) => {
            log(format_args!("deck-acp-pgfsm: bootstrap refused {e:?}"));
            return 1;
        }
    };
    let _ = sys::close(boot);
    let Some(active) = b.handle("pci") else {
        sys::log("deck-acp-pgfsm: private PCI endpoint required");
        return 1;
    };
    let io = Native {
        active,
        quiet: None,
        retained: Vec::new(),
        map_handle: None,
        map_requested: false,
        mapping: None,
        load_attempted: false,
        writes: 0,
        last_guard: None,
    };
    let mut probe = match Probe::new(io, sys::clock() | 1) {
        Ok(p) => p,
        Err(e) => {
            log(format_args!(
                "deck-acp-pgfsm: pre-OPEN initialization refused {e:?}"
            ));
            return 1;
        }
    };
    sys::log(
        "deck-acp-pgfsm: fixed cold experiment; two command stores and at most one1428 status load; shared5s",
    );
    let result = probe.observe();
    log(format_args!(
        "deck-acp-pgfsm: result={result:?} stage={:?} command_attempts={} load_attempted={} raw={:?} complete={}",
        probe.stage, probe.writes_attempted, probe.load_attempted, probe.reading, probe.complete
    ));
    if result.is_err() {
        log(format_args!(
            "deck-acp-pgfsm: last prep/parent/map reply bytes{} handles{} prefix={:02x?}; last leaf guard={:?}",
            probe.last_reply_bytes,
            probe.last_reply_handles,
            probe.last_reply_prefix,
            probe.io().last_guard
        ));
    }
    for (i, r) in probe.parents.iter().enumerate() {
        if let Some(r) = r {
            log(format_args!(
                "deck-acp-pgfsm: parent phase{} nonce{:#x} seq{} error={:?} sampled{}..{} epoch{} Running{} saved{} BAR{:#x}+{:#x} first={:08x?} last={:08x?}",
                i + 1,
                r.request.nonce,
                r.request.sequence,
                r.error,
                r.start_ns,
                r.end_ns,
                r.power_epoch,
                r.running,
                r.saved_count,
                r.bar_start,
                r.bar_size,
                r.first,
                r.last
            ));
        }
    }
    retain(probe)
}
