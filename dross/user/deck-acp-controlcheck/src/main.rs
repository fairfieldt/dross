//! Fixed conditional cold control snapshot. No readiness or PM endpoint.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use core::fmt::{self, Write};
use deck_acp_controlcheck::{Registers, Trace};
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
    trace: Trace,
    next_load: u8,
    raw: [Option<u32>; 4],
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
        if self.mapping != Some(mapping) || self.trace.started {
            return Err(Error::Forbidden);
        }
        let mut trace = core::mem::take(&mut self.trace);
        let result = deck_acp_controlcheck::capture(self, &mut trace, deadline_ns);
        self.trace = trace;
        result
    }
}
impl Native {
    fn prepare_read(&mut self, index: u8, not_before: u64, deadline: u64) -> Result<u64> {
        let m = self.mapping.ok_or(Error::Bar)?;
        let permitted = match index {
            0 => true,
            1 => self.raw[0] == Some(0),
            2 => self.raw[1] == Some(1),
            3 => self.raw[2] == Some(3),
            _ => false,
        };
        if index != self.next_load
            || !permitted
            || self.writes != 2
            || !m.read_only
            || m.address == 0
            || m.address & 4095 != 0
            || m.size != deck_acpcheck::BAR_BYTES
            || m.address
                .checked_add(m.size)
                .is_none_or(|end| end > dross_abi::USER_TOP)
        {
            return Err(Error::Forbidden);
        }
        self.next_load += 1;
        const NAMES: [&str; 4] = ["PGFSM1428", "CONTROL1004", "CLKMUX142c", "SOFT_RESET1000"];
        log(format_args!(
            "deck-acp-controlcheck: intent {} once after fixed guards; VM_READ; command_attempts{} at{}",
            NAMES[index as usize],
            self.writes,
            sys::clock()
        ));
        let now = sys::clock();
        if now < not_before {
            return Err(Error::Clock);
        }
        if now >= deadline {
            return Err(Error::Timeout);
        }
        Ok(m.address)
    }
}
impl Registers for Native {
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn pgfsm_once(&mut self, before: u64, deadline: u64) -> Result<u32> {
        let base = self.prepare_read(0, before, deadline)?;
        // SAFETY: bounded VM_READ mapping/current PCI/APR guards and one-shot.
        let v = unsafe { deck_acp_controlcheck_pgfsm_load(base) };
        self.raw[0] = Some(v);
        Ok(v)
    }
    fn control_once(&mut self, before: u64, deadline: u64) -> Result<u32> {
        let base = self.prepare_read(1, before, deadline)?;
        // SAFETY: the same guarded mapping and fresh PGFSM0 prerequisite.
        let v = unsafe { deck_acp_controlcheck_control_load(base) };
        self.raw[1] = Some(v);
        Ok(v)
    }
    fn clkmux_once(&mut self, before: u64, deadline: u64) -> Result<u32> {
        let base = self.prepare_read(2, before, deadline)?;
        // SAFETY: additionally requires the one fresh CONTROL sample to be1.
        let v = unsafe { deck_acp_controlcheck_clkmux_load(base) };
        self.raw[2] = Some(v);
        Ok(v)
    }
    fn soft_reset_once(&mut self, before: u64, deadline: u64) -> Result<u32> {
        let base = self.prepare_read(3, before, deadline)?;
        // SAFETY: additionally requires the one fresh CLKMUX sample to be3.
        let v = unsafe { deck_acp_controlcheck_reset_load(base) };
        self.raw[3] = Some(v);
        Ok(v)
    }
}
/// # Safety
/// Each helper's base must be the exact qualified VM_READ ACP BAR0 mapping.
/// Native invokes each only once behind its fixed predecessor/deadline guard.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn deck_acp_controlcheck_pgfsm_load(base: u64) -> u32 {
    unsafe { ((base + 0x1428) as *const u32).read_volatile() }
}
/// # Safety
/// Same qualified mapping; fresh PGFSM must be0.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn deck_acp_controlcheck_control_load(base: u64) -> u32 {
    unsafe { ((base + 0x1004) as *const u32).read_volatile() }
}
/// # Safety
/// Same qualified mapping; fresh CONTROL must be1.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn deck_acp_controlcheck_clkmux_load(base: u64) -> u32 {
    unsafe { ((base + 0x142c) as *const u32).read_volatile() }
}
/// # Safety
/// Same qualified mapping; fresh CLKMUX must be3.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn deck_acp_controlcheck_reset_load(base: u64) -> u32 {
    unsafe { ((base + 0x1000) as *const u32).read_volatile() }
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
        "deck-acp-controlcheck: retaining all PCI/mapping/uncertain capabilities until reset; no ready authority",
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
            log(format_args!(
                "deck-acp-controlcheck: bootstrap refused {e:?}"
            ));
            return 1;
        }
    };
    let _ = sys::close(boot);
    let Some(active) = b.handle("pci") else {
        sys::log("deck-acp-controlcheck: private PCI endpoint required");
        return 1;
    };
    let io = Native {
        active,
        quiet: None,
        retained: Vec::new(),
        map_handle: None,
        map_requested: false,
        mapping: None,
        trace: Trace::default(),
        next_load: 0,
        raw: [None; 4],
        writes: 0,
        last_guard: None,
    };
    let mut probe = match Probe::new(io, sys::clock() | 1) {
        Ok(p) => p,
        Err(e) => {
            log(format_args!(
                "deck-acp-controlcheck: pre-OPEN initialization refused {e:?}"
            ));
            return 1;
        }
    };
    sys::log(
        "deck-acp-controlcheck: fixed cold snapshot; PGFSM0 then CONTROL1 then CLKMUX3 then reset0; conditional reads once; shared5s",
    );
    let result = probe.observe();
    let qualified = probe
        .io()
        .trace
        .legacy_context_qualified(probe.complete && result.is_ok());
    log(format_args!(
        "deck-acp-controlcheck: protocol_result={result:?} stage={:?} command_attempts={} post_guards_complete={} legacy_context_qualified={} observation={:?}",
        probe.stage,
        probe.writes_attempted,
        probe.complete,
        qualified,
        probe.io().trace
    ));
    if result.is_err() {
        log(format_args!(
            "deck-acp-controlcheck: last prep/parent/map reply bytes{} handles{} prefix={:02x?}; last leaf guard={:?}",
            probe.last_reply_bytes,
            probe.last_reply_handles,
            probe.last_reply_prefix,
            probe.io().last_guard
        ));
    }
    for (i, r) in probe.parents.iter().enumerate() {
        if let Some(r) = r {
            log(format_args!(
                "deck-acp-controlcheck: parent phase{} nonce{:#x} seq{} error={:?} sampled{}..{} epoch{} Running{} saved{} BAR{:#x}+{:#x} first={:08x?} last={:08x?}",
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
