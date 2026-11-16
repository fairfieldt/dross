//! The modem, started the first time a client asks, and the location service behind
//! `location_control::service::Backend`.
//!
//! Start-up (the files from the UFS owner, the boot, the link: about 10 s) runs on a thread of its own, so
//! `location/control` keeps answering - Starting - while it runs. Once up, the modem runs until the device restarts;
//! this process serves its link in short steps whether or not a location session runs, and a new run of this
//! service takes it over from the handoff (crate::handoff).
use crate::{
    boot::{self, Backend as Running},
    files,
    link::Link,
    loc::{Loc, Port},
};
use dross_rt::{
    Error, Handle, println,
    sync::{Receiver, channel},
};
use oscar_location_control::{
    BackendKind, Description, Readiness, Result as ControlResult, State, Status, service::Backend,
};

/// How long the UFS owner may take to read the files.
const FILES_LIMIT_NS: u64 = 30_000_000_000;
/// Start-up that has not reported by then has failed.
const START_LIMIT_NS: u64 = 90_000_000_000;
/// How long to wait for the location service's announcement after start-up.
const PORT_LIMIT_NS: u64 = 10_000_000_000;
const STACK_BYTES: u64 = 1 << 20;
/// One serve step's budget.
const STEP_NS: u64 = 20_000_000;

/// The grants a cold start takes, all from the bootstrap.
#[derive(Clone, Copy)]
pub struct Grants {
    pub power: Handle,
    pub firmware: Handle,
    pub ipc: Handle,
    pub files: Handle,
}

pub struct Up {
    /// The modem's session, SMEM and SMP2P edge (boot::Backend).
    pub running: Running,
    pub link: Link,
    pub port: Option<Port>,
    pub dms: Option<Port>,
    pub up_at: u64,
}

enum Phase {
    /// Not started; the grants are here (None: some were missing).
    Down(Option<Grants>),
    Starting { since: u64, done: Receiver<Result<(Running, Link), &'static str>> },
    Up(Up),
    Failed,
}

pub struct Modem {
    phase: Phase,
    /// When the client asked for the session now wanted, if one is.
    wanted: Option<u64>,
    loc: Option<Loc>,
    /// A stopped session finishing its Stop exchange.
    closing: Option<Loc>,
    /// Operating-mode reads asked so far: each session's has its own transaction.
    reads: u16,
}

/// Files, boot, link: on the start-up thread.
fn bring_up(grants: Grants) -> Result<(Running, Link), &'static str> {
    let firmware = files::request(grants.files, FILES_LIMIT_NS)?;
    let running = boot::start(grants.power, grants.firmware, grants.ipc, &firmware)?;
    let nv = firmware.nv()?;
    let wlan = firmware.release_boot();
    let link = Link::attach(&running, grants.ipc, wlan, nv)?;
    Ok((running, link))
}

impl Modem {
    pub fn new(grants: Option<Grants>) -> Self {
        if grants.is_none() {
            println!("modemd: modem grants missing; location unavailable");
        }
        Self { phase: Phase::Down(grants), wanted: None, loc: None, closing: None, reads: 0 }
    }
    /// A modem a previous run of this service handed over.
    pub fn resumed(up: Up) -> Self {
        Self { phase: Phase::Up(up), wanted: None, loc: None, closing: None, reads: 0 }
    }

    /// The running modem's link, for the QRTR endpoint and the handoff.
    pub fn up(&mut self) -> Option<&mut Up> {
        match &mut self.phase {
            Phase::Up(up) => Some(up),
            _ => None,
        }
    }
    /// Whether start-up is running on its thread (a stop must wait for it, or leave it).
    pub fn starting(&self) -> bool {
        matches!(self.phase, Phase::Starting { .. })
    }
    /// A location session, running or closing: the handoff refuses to carry one.
    pub fn session_open(&self) -> bool {
        self.loc.is_some() || self.closing.is_some()
    }

    /// Starts the modem with no location session: at boot (`%modem-start=boot`), for a QRTR client such as Wi-Fi,
    /// whose WLFW service the modem announces once it runs. Nothing happens if it is starting or up already.
    pub fn power_on(&mut self, now: u64) {
        if let Phase::Down(grants) = &mut self.phase {
            let Some(grants) = grants.take() else { return };
            let (send, done) = channel();
            let thread = dross_rt::thread::spawn_with(
                dross_rt::thread::Options { stack_bytes: STACK_BYTES, ..Default::default() },
                move || {
                    let _ = send.send(bring_up(grants));
                },
            );
            match thread {
                Ok(handle) => {
                    let _ = handle.detach();
                    println!("modemd: starting the modem");
                    self.phase = Phase::Starting { since: now, done };
                }
                Err(e) => {
                    println!("modemd: no start-up thread {e:?}");
                    self.phase = Phase::Failed;
                }
            }
        }
    }

    /// One turn of the owner's loop. Returns true while the modem needs serving often (a session is running or
    /// starting).
    pub fn pump(&mut self, now: u64) -> bool {
        match &mut self.phase {
            Phase::Down(_) | Phase::Failed => return false,
            Phase::Starting { since, done } => {
                let since = *since;
                let result = done.try_iter().next();
                match result {
                    Some(Ok((running, link))) => {
                        println!("modemd: modem up in {} ms", (now - since) / 1_000_000);
                        self.phase = Phase::Up(Up { running, link, port: None, dms: None, up_at: now });
                    }
                    Some(Err(why)) => {
                        println!("modemd: start-up failed: {why}");
                        self.phase = Phase::Failed;
                    }
                    None if now - since > START_LIMIT_NS => {
                        println!("modemd: start-up did not finish");
                        self.phase = Phase::Failed;
                    }
                    None => {}
                }
                return true;
            }
            Phase::Up(_) => {}
        }
        let Phase::Up(up) = &mut self.phase else { return false };
        let served = Link::live(&mut up.running).and_then(|_| up.link.serve(STEP_NS));
        if let Err(why) = served {
            println!("modemd: {why}; the modem is gone");
            self.phase = Phase::Failed;
            self.loc = None;
            self.closing = None;
            return false;
        }
        let ports = &mut up.link.protocol;
        if up.port.is_none() && (self.wanted.is_some() || self.loc.is_some()) {
            match Port::open(ports) {
                Ok(p) => up.port = Some(p),
                Err(Error::NotFound) if now - up.up_at < PORT_LIMIT_NS => {}
                Err(e) => {
                    println!("modemd: no location port {e:?}");
                    self.wanted = None;
                }
            }
        }
        let Some(port) = up.port else { return self.wanted.is_some() };
        if self.wanted.is_some() && self.loc.is_none() {
            if up.dms.is_none() {
                match Port::dms(ports) {
                    Ok(p) => up.dms = Some(p),
                    Err(e) => println!("modemd: no DMS port {e:?}; operating mode not read"),
                }
            }
            self.reads = self.reads.wrapping_add(1).max(1);
            match Loc::begin(ports, &port, up.dms.as_ref(), self.reads, now) {
                Ok(loc) => self.loc = Some(loc),
                Err(e) => println!("modemd: location session refused {e:?}"),
            }
            self.wanted = None;
        }
        // Only the running session reads the DMS port; it would drop a closing one's late answer, and vice versa.
        let dms = up.dms;
        for (slot, dms) in [(&mut self.loc, dms.as_ref()), (&mut self.closing, None)] {
            if let Some(loc) = slot {
                if loc.step(ports, &port, dms, now).is_err() || loc.done() {
                    *slot = None;
                }
            }
        }
        self.loc.is_some() || self.closing.is_some()
    }

    /// Wait for the modem (its interrupt) or `ns`, whichever comes first.
    pub fn wait(&mut self, ns: u64) {
        match &self.phase {
            Phase::Up(up) => up.link.wait(ns),
            _ => dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(ns)),
        }
    }

    /// Give the running modem to the handoff; the process then exits.
    pub fn take_up(&mut self) -> Option<Up> {
        match core::mem::replace(&mut self.phase, Phase::Failed) {
            Phase::Up(up) => Some(up),
            other => {
                self.phase = other;
                None
            }
        }
    }
}

impl Backend for Modem {
    fn description(&self) -> Description {
        let ready = match &self.phase {
            Phase::Down(Some(_)) | Phase::Starting { .. } | Phase::Up(_) => true,
            Phase::Down(None) | Phase::Failed => false,
        };
        Description {
            backend: BackendKind::QualcommModem,
            readiness: if ready { Readiness::Ready } else { Readiness::Unavailable },
        }
    }

    fn status(&self, now: u64) -> Status {
        if let Some(loc) = &self.loc {
            return loc.status(now);
        }
        match (&self.phase, self.wanted) {
            (Phase::Failed, Some(at)) => Status { state: State::Failed, since_start_ms: since(now, at), ..Status::default() },
            (_, Some(at)) => Status { state: State::Starting, since_start_ms: since(now, at), ..Status::default() },
            _ => Status::default(),
        }
    }

    fn start(&mut self, now: u64) -> ControlResult<()> {
        if matches!(self.phase, Phase::Down(None)) {
            return Err(oscar_location_control::Error::Unavailable);
        }
        self.power_on(now);
        if matches!(self.phase, Phase::Failed) {
            return Err(oscar_location_control::Error::Unavailable);
        }
        self.wanted = Some(now);
        Ok(())
    }

    fn stop(&mut self, now: u64) -> ControlResult<()> {
        self.wanted = None;
        if let (Some(mut loc), Phase::Up(up)) = (self.loc.take(), &mut self.phase) {
            if let Some(port) = up.port {
                let _ = loc.stop(&mut up.link.protocol, &port, now);
                self.closing = Some(loc);
            }
        }
        Ok(())
    }
}

fn since(now: u64, at: u64) -> u32 {
    ((now.saturating_sub(at)) / 1_000_000).clamp(1, u32::MAX as u64) as u32
}
