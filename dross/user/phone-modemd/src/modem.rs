//! The modem, started the first time a client asks, and the location service
//! behind `location_control::service::Backend`.
//!
//! Start-up (NV snapshot, modem start, WLFW discovery: about 10 s) runs on a
//! thread of its own, so `location/control` keeps answering - Starting - while
//! it runs. The modem starts once per boot and cannot be stopped; once it is up
//! this process serves its file requests in short steps until the device
//! restarts, whether or not a location session runs.
use crate::loc::{Loc, Port};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    println,
    sync::{Receiver, channel},
    sys,
};
use oscar_location_control::{
    BackendKind, Description, Readiness, Result as ControlResult, State, Status, service::Backend,
};

const STEP_NS: u64 = 20_000_000;
/// Start-up that has not reported by then has failed: its thread keeps what it
/// holds until the device restarts, as a failed start-up must.
const START_LIMIT_NS: u64 = 60_000_000_000;
/// How long to wait for the location service's announcement after start-up.
const PORT_LIMIT_NS: u64 = 10_000_000_000;
const STACK_BYTES: u64 = 1 << 20;

/// Keeps a failed start-up's thread, and everything it may have left the
/// modem owning, until the device restarts.
fn retain() -> ! {
    println!("modemd: start-up failed; its memory is kept until restart");
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(60));
    }
}

/// Firmware (the boot modules if the image has them, else read through ufsd's `block/modem` from the active slot's
/// modem partition and sealed here), then the NV snapshot ufsd seals as RMTFS backing, then modem start and WLFW
/// discovery as the Wi-Fi gate runs them (ufsd::rfsa). Returns the WLFW session; what keeps it alive is never
/// released.
fn bring_up(grants: Grants) -> Option<Handle> {
    use ufsd::{
        client::BlockClient,
        modem_load,
        rfsa::{self, Firmware, Inputs},
    };
    let Grants { boot, storage } = grants;
    let firmware = match Firmware::from_boot(&boot) {
        Some(firmware) => firmware,
        None => {
            let partition = BlockClient::connect(storage, MODEM_PARTITION)
                .inspect_err(|e| println!("modemd: {MODEM_PARTITION}: {e:?}"))
                .ok()?;
            let size = partition.len();
            match modem_load::load(boot.handle("resource/qcom-mss-start")?, partition, size) {
                Ok(firmware) => firmware,
                Err(e) => {
                    println!("modemd: firmware from the modem partition: {e}");
                    return None;
                }
            }
        }
    };
    let inputs = Inputs::with_firmware(&boot, firmware)?;
    // RMTFS allows one attempt per boot, and the backing comes from the UFS owner.
    let backing = BlockClient::connect(storage, MODEM_PARTITION).ok()?.nv_backing();
    let backing = match backing {
        Ok(backing) => backing,
        Err(status) => {
            println!("modemd: no RMTFS backing from ufsd ({status})");
            return None;
        }
    };
    let started = rfsa::start_with_backing(&inputs, backing, retain)?;
    let session = started.session;
    // The MSS lease and the sealed backing live as long as the modem.
    core::mem::forget(started);
    Some(session)
}

/// ufsd's read-only view of the active slot's modem partition.
const MODEM_PARTITION: &str = "block/modem";

/// The modem's grants, and `storage`, the broker view that reaches ufsd's `block/modem`. Nothing is asked of ufsd
/// until a client starts a session.
struct Grants {
    boot: Bootstrap,
    storage: Handle,
}

enum Phase {
    /// Not started; the grants are still here (None: they were missing or refused).
    Down(Option<Grants>),
    Starting { since: u64, done: Receiver<Option<Handle>> },
    /// `dms`: the port for the operating-mode read, opened with the first session.
    Up { session: Handle, port: Option<Port>, dms: Option<Port>, up_at: u64 },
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

impl Modem {
    /// `boot` holds the grants `ufsd::rfsa::Inputs` needs and the `modem-storage` view.
    pub fn new(boot: Bootstrap) -> Self {
        Self { phase: Phase::Down(Self::grants(boot)), wanted: None, loc: None, closing: None, reads: 0 }
    }

    fn grants(boot: Bootstrap) -> Option<Grants> {
        if !Self::ready(&boot) {
            println!("modemd: modem grants or board data missing; location unavailable");
            return None;
        }
        let Some(storage) = boot.handle("modem-storage") else {
            println!("modemd: no view of ufsd's block/modem; location unavailable");
            return None;
        };
        Some(Grants { boot, storage })
    }

    /// The grants are here; the firmware comes from the boot image or the modem partition.
    fn ready(boot: &Bootstrap) -> bool {
        let placeholder = ufsd::rfsa::Firmware { mba: Handle(0), bundle: Handle(0), wlan: Handle(0) };
        ufsd::rfsa::Inputs::with_firmware(boot, placeholder).is_some()
    }

    /// Whether the modem has been started this boot: TrustZone starts it once, and a later run can't start it again.
    pub fn started(&self) -> bool {
        matches!(self.phase, Phase::Starting { .. } | Phase::Up { .. })
    }

    /// One turn of the owner's loop. Returns true while the modem needs serving
    /// often (a session is running or starting).
    pub fn pump(&mut self, now: u64) -> bool {
        match &mut self.phase {
            Phase::Down(_) | Phase::Failed => return false,
            Phase::Starting { since, done } => {
                let since = *since;
                let result = done.try_iter().next();
                match result {
                    Some(Some(session)) => {
                        println!("modemd: modem up in {} ms", (now - since) / 1_000_000);
                        self.phase = Phase::Up { session, port: None, dms: None, up_at: now };
                    }
                    Some(None) => {
                        println!("modemd: start-up refused");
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
            Phase::Up { .. } => {}
        }
        let Phase::Up { session, port, dms, up_at } = &mut self.phase else { return false };
        let session = *session;
        if let Err(e) = sys::modem_serve(session, STEP_NS) {
            println!("modemd: serve {e:?}; the modem is gone");
            self.phase = Phase::Failed;
            self.loc = None;
            self.closing = None;
            return false;
        }
        if port.is_none() && (self.wanted.is_some() || self.loc.is_some()) {
            match Port::open(session) {
                Ok(p) => *port = Some(p),
                Err(Error::NotFound) if now - *up_at < PORT_LIMIT_NS => {}
                Err(e) => {
                    println!("modemd: no location port {e:?}");
                    self.wanted = None;
                }
            }
        }
        let Some(port) = port.as_ref() else { return self.wanted.is_some() };
        if self.wanted.is_some() && self.loc.is_none() {
            if dms.is_none() {
                match Port::dms(session) {
                    Ok(p) => *dms = Some(p),
                    Err(e) => println!("modemd: no DMS port {e:?}; operating mode not read"),
                }
            }
            self.reads = self.reads.wrapping_add(1).max(1);
            match Loc::begin(port, dms.as_ref(), self.reads, now) {
                Ok(loc) => self.loc = Some(loc),
                Err(e) => println!("modemd: location session refused {e:?}"),
            }
            self.wanted = None;
        }
        // Only the running session reads the DMS port; it would drop a closing one's late answer, and vice versa.
        for (slot, dms) in [(&mut self.loc, dms.as_ref()), (&mut self.closing, None)] {
            if let Some(loc) = slot {
                if loc.step(port, dms, now).is_err() || loc.done() {
                    *slot = None;
                }
            }
        }
        self.loc.is_some() || self.closing.is_some()
    }
}

impl Backend for Modem {
    fn description(&self) -> Description {
        let ready = match &self.phase {
            Phase::Down(Some(_)) => true,
            Phase::Down(None) | Phase::Failed => false,
            Phase::Starting { .. } | Phase::Up { .. } => true,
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
        if let Phase::Down(boot) = &mut self.phase {
            let Some(grants) = boot.take() else { return Err(oscar_location_control::Error::Unavailable) };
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
                    return Err(oscar_location_control::Error::Unavailable);
                }
            }
        }
        if matches!(self.phase, Phase::Failed) {
            return Err(oscar_location_control::Error::Unavailable);
        }
        self.wanted = Some(now);
        Ok(())
    }

    fn stop(&mut self, now: u64) -> ControlResult<()> {
        self.wanted = None;
        if let (Some(mut loc), Phase::Up { port: Some(port), .. }) = (self.loc.take(), &self.phase) {
            let _ = loc.stop(port, now);
            self.closing = Some(loc);
        }
        Ok(())
    }
}

fn since(now: u64, at: u64) -> u32 {
    ((now.saturating_sub(at)) / 1_000_000).clamp(1, u32::MAX as u64) as u32
}
