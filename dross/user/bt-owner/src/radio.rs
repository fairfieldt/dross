//! The long-lived Bluetooth owner (btd, phone/plans/bluetooth.md "The long-lived owner"): one
//! process holds power profile 8 and the UART for a whole session and serves `bluetooth/control`
//! from start to end, with the controller powered only while Bluetooth is on.
//!
//! [`Radio`] is the service's backend and drives the controller towards what clients asked for:
//!
//! - **On**: qca-bt's start-up (power-off and power-on bytes, version, baud switch, patch and NVM
//!   download, `HCI_Reset`), then bt-host's start-up over the receive-only link ([`Phone`] over
//!   [`PhoneLink`]) and a fresh random static address. Status shows On once the host is ready.
//! - **Off**: bt-host's reset (when the host is idle; a running scan is cut short instead), then
//!   qca-bt's shutdown: the pre-shutdown command and the power-off byte. The controller is then
//!   powered down and idle; the rails stay voted, as no off-vote is ever sent. Status shows Off once
//!   the byte has left.
//!
//! The owner serves from its start with Bluetooth off and takes the hardware at the first power-on
//! ([`Platform::acquire`]: power profile 8 and UART_ATTACH), then holds it to the session's end.
//! Until then it touches nothing, and its acquisition does not meet the session's own at start-up
//! (dwc3d gives up on a Busy one). Every power-on runs the whole start-up, which begins with the
//! power-off byte; the power-off byte clears the controller's patch. A start-up that fails, a host
//! that stops answering, a link error or a command the receive-only rule refuses all end in the
//! shutdown, with Bluetooth off; a later SetPower(true) tries again. If the hardware cannot be
//! taken, the service says it is unavailable.
//!
//! The same refusals as [`Phone`]: Pair, Confirm, Connect and Disconnect are Denied before any
//! host sees them; discovery is the owner's passive LE-only one; the link passes only start-up,
//! event masks, the random address and passive scan parameters. Nothing transmits on air.
//!
//! [`Service`] is the owner's loop: poll the radio, answer clients, and when the session ends
//! (`%session-ms`) power the controller off and stop. Its [`Verdict`] is the last console line.
//!
//! Privacy: as for [`Phone`]; the lines here are counts, times and signal strength only.
use crate::{Found, MS, Phone, PhoneLink, Summary, judge, passive};
use alloc::{boxed::Box, format, string::String, vec::Vec};
use bt_host::DiscoveryConfig;
use core::ptr::NonNull;
use oscar_bluetooth_control::{
    BackendKind, Description, Device, DeviceId, DiscoveryState, Error, MAX_DISCOVERED, Pairing, Power, Readiness,
    Result as BtResult, Transport,
    host::{Link as _, Notice},
    operation,
    service::{Backend, Controller},
    transports,
};
use qca_bt::{
    link::Link,
    port::Port,
    startup::{self, Config, Shutdown, Stage, Startup, Step},
};

/// From the first UART byte to the qca-bt link (btcheck's START_BUDGET_MS); the phone takes 1.2 s.
pub const START_MS: u64 = 6000;
/// Bound on each controller answer during start-up (btcheck's START_REPLY_MS).
const START_REPLY_MS: u64 = 3000;
/// From the link to bt-host's start-up being done (about 15 ms on the phone).
const HOST_MS: u64 = 2000;
/// For bt-host's reset before a shutdown.
const RESET_MS: u64 = 1000;
/// Bound on the pre-shutdown command's answer, and on the whole shutdown (btcheck's).
const PRE_SHUTDOWN_MS: u64 = 1000;
const SHUTDOWN_MS: u64 = 2 * PRE_SHUTDOWN_MS;
/// After the session ends, for the power-off: a reset and a shutdown, with slack.
pub const CLOSE_MS: u64 = RESET_MS + SHUTDOWN_MS + 1000;
/// Start-up or shutdown steps per poll, so clients are answered while the patch goes down.
const STEPS: usize = 64;

/// The controller's files, as the image packs them: `crbtfw21.tlv` and `crnv21.bin`.
#[derive(Clone, Copy)]
pub struct Files {
    pub patch: &'static [u8],
    pub nvm: &'static [u8],
}

/// Where a start-up stopped, as the result lines name it.
pub fn stage_name(stage: Stage) -> &'static str {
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

/// The step a start-up error names.
pub fn start_step<E>(e: &startup::Error<E>) -> &'static str {
    use startup::Error as E;
    match e {
        E::TxStuck(st) | E::Timeout(st) | E::Link(st) | E::Segment { stage: st, .. } => stage_name(*st),
        E::Version(_) => "version",
        E::Patch(_) | E::Nvm(_) | E::Unexpected => "files",
        E::CommandStatus { .. } => "vendor command",
        E::ResetStatus(_) => "HCI reset",
        E::Port(_) => "uart",
    }
}

/// A copy of the NVM file for one start-up, which edits it in place as Linux edits its copy.
/// [`Startup`] borrows it for its whole life, and that life is inside the owner's own state, so
/// the copy is leaked for it and freed once that start-up is over: `Chip::Starting` declares its
/// `startup` before its copy, so the start-up drops first, and every path that takes the start-up
/// out consumes it (into a link, which holds no file) before the copy goes.
struct NvmCopy(NonNull<[u8]>);

impl NvmCopy {
    fn new(nvm: &[u8]) -> (Self, &'static mut [u8]) {
        let raw = Box::into_raw(nvm.to_vec().into_boxed_slice());
        // SAFETY: a fresh allocation. The one reference handed out lives in the start-up, which
        // ends before this copy is dropped (see above).
        unsafe { (Self(NonNull::new_unchecked(raw)), &mut *raw) }
    }
}

impl Drop for NvmCopy {
    fn drop(&mut self) {
        // SAFETY: from Box::into_raw in `new`; the start-up that borrowed it is gone.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

type UpPhone<P, R> = Phone<PhoneLink<Option<Link<P>>, R>>;

enum Chip<P: Port, R>
where
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool,
{
    /// Before the first power-on: no power profile or UART taken, nothing touched.
    Unpowered,
    /// Powered down: the power-off byte has left. The UART is at 2400 baud with flow off.
    Off(P),
    /// qca-bt's start-up. `begin`: port time of the first UART byte (microseconds).
    Starting { startup: Startup<'static, P>, nvm: Option<NvmCopy>, begin: u64 },
    /// The controller is started; bt-host runs over the receive-only link. `ready`: the host's
    /// start-up is done (by `deadline`, ms). `closing`: the host's reset before a shutdown runs, to
    /// be done by then (ms).
    Up { phone: UpPhone<P, R>, begin: u64, ready: bool, deadline: u64, closing: Option<u64> },
    /// qca-bt's shutdown, to be done by `deadline` (ms). `pre_shutdown`: it sends the pre-shutdown
    /// command first.
    Stopping { shutdown: Shutdown<P>, deadline: u64, pre_shutdown: bool },
    /// The port is gone (a link taken twice; not expected). Described as unavailable.
    Lost,
}

/// What the owner did, as counts. No address, name or advertising data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Start-ups begun.
    pub power_ons: u32,
    /// Power-ons whose host start-up finished (Status On).
    pub ready: u32,
    /// The slowest of those, from the first UART byte to HCI ready.
    pub ready_ms: Option<u64>,
    /// Shutdowns after a power-on whose power-off byte left.
    pub power_offs: u32,
    /// Discoveries completed.
    pub scans: u32,
    /// Pair, Confirm, Connect and Disconnect requests refused.
    pub denied: u32,
    /// The first failure, as the verdict names it.
    pub failed: Option<&'static str>,
}

/// The platform's side of the owner.
pub trait Platform<P: Port> {
    /// The hardware, at the first power-on: the power profile held and the UART attached. None if
    /// it cannot be had (the platform says why); the service is then unavailable.
    fn acquire(&mut self) -> Option<P>;
    /// Monotonic microseconds: the port's time if there is a port.
    fn now_us(&mut self, port: Option<&mut P>) -> u64;
    /// One console line (the kernel adds the program's prefix).
    fn line(&mut self, text: &str);
    /// Before each start-up (the phone clears its UART notes).
    fn starting(&mut self, _port: &mut P) {}
    /// A start-up or shutdown failed: what the port can tell about where it stopped.
    fn failed(&mut self, _port: &mut P) {}
    /// At HCI ready (`ending` false) and before the shutdown that follows (`ending` true): false
    /// if the port counted receive errors in between (the phone reads the UART's counters).
    fn on_period(&mut self, _port: &mut P, _ending: bool) -> bool {
        true
    }
    /// The controller is off again.
    fn off(&mut self, _port: &mut P) {}
    /// Answer `bluetooth/control` clients; how many are connected.
    fn serve<B: Backend>(&mut self, _controller: &mut Controller<B>) -> usize {
        0
    }
    /// Nothing more to do now: yield (`busy`) or wait a little.
    fn idle(&mut self, port: Option<&mut P>, busy: bool);
}

/// The long-lived owner's backend: see the module's documentation.
pub struct Radio<P: Port, R>
where
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool,
{
    chip: Chip<P, R>,
    files: Files,
    random: R,
    discovery: DiscoveryConfig,
    /// What clients asked for: On or Off.
    target: Power,
    /// The session is over: power stays off.
    closed: bool,
    /// The hardware could not be had.
    unavailable: bool,
    pub stats: Stats,
    /// The discovery in progress: when it was first seen running (ns), and its counts once done.
    scan_since: Option<u64>,
    found: Option<Found>,
    /// The controller's version and buffers were printed (once, at the first power-on).
    described: bool,
    /// The bond the store holds, if any: the address the user chose and its key. Handed to the
    /// backend when the controller comes up; a key never leaves the store except into the backend,
    /// and the backend hands a new one back through `classic_bond`.
    headset: Option<([u8; 6], [u8; 16])>,
}

impl<P, R> Radio<P, R>
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool + Clone,
{
    /// Bluetooth off, nothing taken yet. `random` fills a buffer from the kernel's entropy and
    /// says whether it could.
    /// The bond the store holds, if any: the device the user chose in an earlier session. A device
    /// the user discovers and pairs now is chosen through the service, not here.
    pub fn set_bond(&mut self, bond: Option<([u8; 6], [u8; 16])>) {
        self.headset = bond;
    }

    /// What a client's discovery runs. The phone's owner passes [`crate::user_discovery`]: a passive
    /// LE scan and a BR/EDR inquiry, so a classic headset can be offered to the user. The default is
    /// LE only, which is what the acceptance checks use.
    pub fn set_discovery(&mut self, discovery: DiscoveryConfig) {
        self.discovery = discovery;
    }

    pub fn new(files: Files, random: R) -> Self {
        Self {
            chip: Chip::Unpowered,
            files,
            random,
            discovery: passive(),
            target: Power::Off,
            closed: false,
            unavailable: false,
            stats: Stats::default(),
            scan_since: None,
            found: None,
            described: false,
            headset: None,
        }
    }

    /// Discoveries run with `config` instead of [`passive`]: tests show the link refusing others.
    #[cfg(test)]
    pub(crate) fn with_discovery(mut self, config: DiscoveryConfig) -> Self {
        self.discovery = config;
        self
    }

    /// The UART, once taken.
    pub fn port(&mut self) -> Option<&mut P> {
        match &mut self.chip {
            Chip::Off(port) => Some(port),
            Chip::Starting { startup, .. } => Some(startup.port()),
            Chip::Up { phone, .. } => phone.link().port(),
            Chip::Stopping { shutdown, .. } => Some(shutdown.port()),
            Chip::Unpowered | Chip::Lost => None,
        }
    }

    /// Powered down (or never powered), and asked to stay so.
    pub fn is_off(&self) -> bool {
        matches!(self.chip, Chip::Off(_) | Chip::Unpowered) && self.target == Power::Off
    }

    /// The session is over: power off and refuse power on from now.
    pub fn close(&mut self) {
        self.closed = true;
        self.target = Power::Off;
    }

    pub(crate) fn fail(&mut self, step: &'static str) {
        self.stats.failed.get_or_insert(step);
    }

    /// A start-up failed: Bluetooth goes off until a client asks again.
    fn give_up(&mut self, step: &'static str) {
        self.fail(step);
        self.target = Power::Off;
    }

    /// The result: counts, the first failure, and the UART's overrun and framing counters, which
    /// the platform reads.
    pub fn verdict(&self, overrun: Option<u64>, framing: Option<u64>) -> Verdict {
        let failed = self.stats.failed.or((!self.is_off()).then_some("power off"));
        Verdict {
            failed,
            on: self.stats.power_ons,
            off: self.stats.power_offs,
            scans: self.stats.scans,
            overrun,
            framing,
        }
    }

    /// A procedure runs: poll again soon.
    fn busy(&self) -> bool {
        match &self.chip {
            Chip::Unpowered | Chip::Off(_) => self.target == Power::On,
            Chip::Starting { .. } | Chip::Stopping { .. } => true,
            Chip::Up { phone, ready, closing, .. } => {
                !ready || closing.is_some() || self.target != Power::On || phone.busy()
            }
            Chip::Lost => false,
        }
    }

    /// Moves the controller towards what clients asked for, and packets both ways. True while a
    /// procedure runs.
    pub fn poll<E: Platform<P>>(&mut self, env: &mut E) -> bool {
        let chip = core::mem::replace(&mut self.chip, Chip::Lost);
        self.chip = match chip {
            Chip::Unpowered if self.target == Power::On => match env.acquire() {
                Some(port) => self.start(port, env),
                None => {
                    self.unavailable = true;
                    self.give_up("power");
                    Chip::Unpowered
                }
            },
            Chip::Off(port) if self.target == Power::On => self.start(port, env),
            Chip::Starting { startup, nvm, begin } => self.starting(startup, nvm, begin, env),
            Chip::Up { phone, begin, ready, deadline, closing } => self.up(phone, begin, ready, deadline, closing, env),
            Chip::Stopping { shutdown, deadline, pre_shutdown } => self.stopping(shutdown, deadline, pre_shutdown, env),
            other => other,
        };
        self.busy()
    }

    fn start<E: Platform<P>>(&mut self, mut port: P, env: &mut E) -> Chip<P, R> {
        env.starting(&mut port);
        self.stats.power_ons += 1;
        let begin = port.now_us();
        let config = Config { reply_timeout_ms: START_REPLY_MS, patch_product: 0x000a, patch_version: None };
        Chip::Starting { startup: Startup::new(port, config), nvm: None, begin }
    }

    /// The shutdown after a power-on; `pre_shutdown` once qca-bt's start-up has finished.
    fn stop(&mut self, mut link: Link<P>, pre_shutdown: bool) -> Chip<P, R> {
        let deadline = link.port().now_ms() + SHUTDOWN_MS;
        self.scan_since = None;
        self.found = None;
        Chip::Stopping { shutdown: Shutdown::new(link, pre_shutdown, PRE_SHUTDOWN_MS), deadline, pre_shutdown }
    }

    fn starting<E: Platform<P>>(
        &mut self,
        mut startup: Startup<'static, P>,
        mut nvm: Option<NvmCopy>,
        begin: u64,
        env: &mut E,
    ) -> Chip<P, R> {
        for _ in 0..STEPS {
            if self.target != Power::On {
                env.line("power on cancelled");
                return self.stop(startup.into_link(), false);
            }
            if startup.port().now_ms() > begin / 1000 + START_MS {
                let st = startup.link().stats();
                env.line(&format!(
                    "start-up over {START_MS} ms; {} bytes sent, {} in, {} junk",
                    st.bytes_sent, st.bytes_received, st.skipped
                ));
                env.failed(startup.port());
                self.give_up("time");
                return self.stop(startup.into_link(), false);
            }
            match startup.step() {
                Ok(Step::Busy) => {}
                Ok(Step::Wait(_)) => break,
                Ok(Step::NeedFiles(names)) => {
                    // Asked once; a second time would drop the copy the start-up holds.
                    if nvm.is_some() {
                        self.give_up("files");
                        return self.stop(startup.into_link(), false);
                    }
                    if names.patch.file() != "crbtfw21.tlv" || names.nvm.file() != "crnv21.bin" {
                        env.line(&format!(
                            "controller asks {} and {}; only crbtfw21/crnv21 are packed",
                            names.patch.file(),
                            names.nvm.file()
                        ));
                        self.give_up("files");
                        return self.stop(startup.into_link(), false);
                    }
                    let (copy, buffer) = NvmCopy::new(self.files.nvm);
                    nvm = Some(copy);
                    if let Err(e) = startup.provide_files(self.files.patch, buffer) {
                        env.line(&format!("files refused {e:?}"));
                        self.give_up("files");
                        return self.stop(startup.into_link(), false);
                    }
                }
                Ok(Step::Done) => {
                    if let Some(r) = startup.report() {
                        if !self.described {
                            let v = r.version;
                            env.line(&format!(
                                "version product {:08x} patch {:04x} rom {:04x} soc {:08x}",
                                v.product_id, v.patch_ver, v.rom_ver, v.soc_id
                            ));
                        }
                        let t = r.timings;
                        env.line(&format!(
                            "start-up: patch {} segments in {} ms, nvm {} in {} ms, reset {} ms",
                            r.patch_segments,
                            t.patch.saturating_sub(t.baud),
                            r.nvm_segments,
                            t.nvm.saturating_sub(t.patch),
                            t.reset.saturating_sub(t.nvm)
                        ));
                    }
                    let mut link = startup.into_link();
                    drop(nvm);
                    let deadline = link.port().now_ms() + HOST_MS;
                    let mut phone =
                        Phone::with_discovery(PhoneLink::new(Some(link), self.random.clone()), self.discovery);
                    phone.set_bond(self.headset);
                    return Chip::Up { phone, begin, ready: false, deadline, closing: None };
                }
                Err(e) => {
                    let step = start_step(&e);
                    env.line(&format!("start-up failed at {step}: {e:?}"));
                    env.failed(startup.port());
                    self.give_up(step);
                    return self.stop(startup.into_link(), false);
                }
            }
        }
        Chip::Starting { startup, nvm, begin }
    }

    fn up<E: Platform<P>>(
        &mut self,
        mut phone: UpPhone<P, R>,
        begin: u64,
        mut ready: bool,
        deadline: u64,
        mut closing: Option<u64>,
        env: &mut E,
    ) -> Chip<P, R> {
        let Some(now_us) = phone.link().port().map(|p| p.now_us()) else {
            self.fail("link");
            return Chip::Lost;
        };
        let (now, now_ms) = (now_us.saturating_mul(1000), now_us / 1000);
        phone.poll(now);
        let mut broken = false;
        for notice in phone.notices() {
            match notice {
                Notice::Ready(info) if !ready => {
                    ready = true;
                    self.stats.ready += 1;
                    let ms = now_us.saturating_sub(begin) / 1000;
                    self.stats.ready_ms = Some(self.stats.ready_ms.map_or(ms, |m| m.max(ms)));
                    if !self.described {
                        self.described = true;
                        let v = info.version;
                        env.line(&format!(
                            "HCI {} rev {:04x}, LMP {} sub {:04x}, manufacturer {:04x}",
                            v.hci_version, v.hci_subversion, v.lmp_version, v.lmp_subversion, v.company_id
                        ));
                        env.line(&format!("LE ACL {} bytes x {}", info.le_buffer.acl_length, info.le_buffer.acl_packets));
                    }
                    env.line(&format!("power on: HCI ready {ms} ms after the first UART byte"));
                    if let Some(port) = phone.link().port() {
                        env.on_period(port, false);
                    }
                }
                // The reset before a shutdown.
                Notice::Ready(_) => {}
                // Boot reports from a paired keyboard or mouse: this owner pairs with nothing.
                Notice::Input(_) => {}
                Notice::Discovered { le, classic, reports, rssi, rssi_unavailable } => {
                    self.found = Some(Found { le, classic, reports, rssi, no_rssi: rssi_unavailable })
                }
                Notice::Failed(f) => {
                    // A failed link is reported below with its error.
                    if !phone.link().failed() {
                        env.line(&format!("host failed at {:?}: {:?}", f.step, f.kind));
                        self.fail("host");
                    }
                    broken = true;
                }
            }
        }
        let counts = &phone.link().counts;
        if counts.refused > 0 {
            env.line(&format!(
                "refused {} packets that are not receive-only, first opcode {:04x}",
                counts.refused,
                counts.first_refused.unwrap_or(0)
            ));
            self.fail("receive-only rule");
            broken = true;
        }
        if let Some(e) = &counts.error {
            env.line(&format!("link failed {e}"));
            self.fail("link");
            broken = true;
        }
        let random_address = counts.random_address_sent;
        match phone.discovery().0 {
            DiscoveryState::Running if self.scan_since.is_none() => self.scan_since = Some(now),
            DiscoveryState::Complete => {
                if let (Some(since), Some(f)) = (self.scan_since.take(), self.found.take()) {
                    let devices = phone.discovery().1;
                    let le = devices.iter().filter(|d| d.id.transport == Transport::Le).count() as u32;
                    let summary = Summary {
                        elapsed_ms: (now - since) / MS,
                        reports: f.reports,
                        devices: le,
                        capped: devices.len() >= MAX_DISCOVERED,
                        rssi: f.rssi,
                        no_rssi: f.no_rssi,
                        classic: devices.len() as u32 - le,
                    };
                    self.stats.scans += 1;
                    // The owner's discovery may ask the air for classic devices, when the user did.
                    if let Some(step) = judge(summary, f, self.discovery.inquiry_length > 0, |t| env.line(t)) {
                        self.fail(step);
                    }
                    if !random_address {
                        env.line("scanned without a random address");
                        self.fail("random address");
                    }
                }
            }
            DiscoveryState::Failed if self.scan_since.take().is_some() => {
                env.line("discovery failed");
                self.fail("scan");
            }
            _ => {}
        }
        if !ready && !broken && now_ms > deadline {
            env.line(&format!("host start-up not done in {HOST_MS} ms"));
            self.fail("time");
            broken = true;
        }
        if broken {
            // Bluetooth goes off: the controller's state is not known.
            self.target = Power::Off;
        }
        if self.target == Power::On {
            return Chip::Up { phone, begin, ready, deadline, closing };
        }
        // Off: the host's reset (as SetPower(false) on the host does), then the shutdown. A host
        // that is not idle (a scan runs) refuses the reset; the power-off byte ends the scan.
        let clean = !broken && phone.link().counts.error.is_none();
        match closing {
            None if clean && ready && phone.power() == Power::On && phone.set_power(false, now).is_ok() => {
                closing = Some(now_ms + RESET_MS);
                Chip::Up { phone, begin, ready, deadline, closing }
            }
            Some(until) if phone.power() != Power::Off && now_ms <= until && clean => {
                Chip::Up { phone, begin, ready, deadline, closing }
            }
            _ => self.shut(phone, ready, clean, env),
        }
    }

    fn shut<E: Platform<P>>(&mut self, mut phone: UpPhone<P, R>, ready: bool, clean: bool, env: &mut E) -> Chip<P, R> {
        if ready && let Some(port) = phone.link().port() && !env.on_period(port, true) {
            env.line("UART errors while on");
            self.fail("uart errors");
        }
        let Some(link) = phone.link().take() else {
            self.fail("link");
            return Chip::Lost;
        };
        // The device list goes with the host.
        drop(phone);
        // qca_power_off: the pre-shutdown command once HCI is up, unless the link has failed.
        self.stop(link, clean)
    }

    fn stopping<E: Platform<P>>(
        &mut self,
        mut shutdown: Shutdown<P>,
        deadline: u64,
        pre_shutdown: bool,
        env: &mut E,
    ) -> Chip<P, R> {
        for _ in 0..STEPS {
            let now = shutdown.port().now_ms();
            match shutdown.step() {
                Ok(Step::Done) => {
                    let r = shutdown.report().unwrap_or_default();
                    if r.pulse_sent {
                        self.stats.power_offs += 1;
                    }
                    let pre = if !pre_shutdown {
                        "skipped"
                    } else if r.pre_shutdown_answered {
                        "answered"
                    } else {
                        "unanswered"
                    };
                    let byte = if r.pulse_sent { "sent" } else { "NOT sent" };
                    env.line(&format!("power off: pre-shutdown {pre}, power-off byte {byte}"));
                    if !r.pulse_sent {
                        self.fail("power off");
                    }
                    let mut port = shutdown.into_port();
                    env.off(&mut port);
                    return Chip::Off(port);
                }
                Ok(_) if now > deadline => {
                    env.line("shutdown did not finish");
                    self.fail("shutdown");
                    let mut port = shutdown.into_port();
                    env.off(&mut port);
                    return Chip::Off(port);
                }
                Ok(Step::Busy) => {}
                Ok(_) => break,
                Err(e) => {
                    env.line(&format!("shutdown failed {e:?}"));
                    env.failed(shutdown.port());
                    self.fail("shutdown");
                    let mut port = shutdown.into_port();
                    env.off(&mut port);
                    return Chip::Off(port);
                }
            }
        }
        Chip::Stopping { shutdown, deadline, pre_shutdown }
    }

    fn deny(&mut self) -> BtResult<()> {
        self.stats.denied += 1;
        Err(Error::Denied)
    }
}

impl<P, R> Backend for Radio<P, R>
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool + Clone,
{
    /// Discovery and power, the radio on or off, unless the hardware could not be had.
    fn description(&self) -> Description {
        let lost = self.unavailable || matches!(self.chip, Chip::Lost);
        Description {
            backend: BackendKind::QualcommWcn3990,
            readiness: if lost { Readiness::Unavailable } else { Readiness::Ready },
            operations: if lost { 0 } else { operation::DISCOVER | operation::POWER },
            transports: if self.discovery.le_ms != 0 { transports::LE } else { 0 }
                | if self.discovery.inquiry_length != 0 { transports::CLASSIC } else { 0 },
        }
    }
    /// On once the host is ready, Off once the power-off byte has left, Unknown in between.
    fn power(&self) -> Power {
        match &self.chip {
            Chip::Unpowered | Chip::Off(_) if self.target == Power::Off => Power::Off,
            Chip::Up { phone, closing: None, .. } if self.target == Power::On => phone.power(),
            _ => Power::Unknown,
        }
    }
    fn address(&self) -> Option<[u8; 6]> {
        None
    }
    /// Never blocks: the owner's loop moves the controller there.
    fn set_power(&mut self, on: bool, _now: u64) -> BtResult<()> {
        if on && (self.closed || self.unavailable) {
            return Err(Error::Unavailable);
        }
        self.target = if on { Power::On } else { Power::Off };
        Ok(())
    }
    fn start_discovery(&mut self, now: u64) -> BtResult<()> {
        match &mut self.chip {
            Chip::Up { phone, closing: None, .. } if self.target == Power::On => phone.start_discovery(now),
            _ => Err(Error::BadState),
        }
    }
    fn discovery(&self) -> (DiscoveryState, &[Device]) {
        match &self.chip {
            Chip::Up { phone, .. } => phone.discovery(),
            _ => (DiscoveryState::Idle, &[]),
        }
    }
    fn pair(&mut self, _: DeviceId, _: u64) -> BtResult<()> {
        self.deny()
    }
    fn pairing(&self) -> Pairing {
        Pairing::IDLE
    }
    fn confirm(&mut self, _: bool, _: u64) -> BtResult<()> {
        self.deny()
    }
    fn connect(&mut self, _: DeviceId, _: u64) -> BtResult<()> {
        self.deny()
    }
    fn disconnect(&mut self, _: DeviceId, _: u64) -> BtResult<()> {
        self.deny()
    }
    fn forget(&mut self, _: DeviceId) -> BtResult<()> {
        Err(Error::Unsupported)
    }
    fn devices(&self) -> Vec<Device> {
        Vec::new()
    }
}

/// The owner's loop for one session: poll the radio, answer clients, and at the session's end
/// power the controller off and stop.
pub struct Service<P: Port, R>
where
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool + Clone,
{
    c: Controller<Radio<P, R>>,
    /// Port time the session ends at (microseconds).
    end_us: u64,
    /// Once it has: the port time the power-off must be done by.
    closing: Option<u64>,
}

impl<P, R> Service<P, R>
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool + Clone,
{
    pub fn new(radio: Radio<P, R>, end_us: u64) -> Self {
        Self { c: Controller::new(radio), end_us, closing: None }
    }
    /// The service as clients reach it.
    pub fn controller(&mut self) -> &mut Controller<Radio<P, R>> {
        &mut self.c
    }
    pub fn radio(&mut self) -> &mut Radio<P, R> {
        self.c.backend()
    }
    /// Ends the session at the next pass, as its end time would: Bluetooth is powered off, then
    /// the steps finish. For an owner that init asks to stop (DRIVER-RESTART.md).
    pub fn end(&mut self) {
        self.end_us = 0;
    }
    /// One pass. True when the session is over and the controller off (or past [`CLOSE_MS`]).
    pub fn step<E: Platform<P>>(&mut self, env: &mut E) -> bool {
        let busy = self.c.backend().poll(env);
        env.serve(&mut self.c);
        let radio = self.c.backend();
        let now = env.now_us(radio.port());
        match self.closing {
            None if now >= self.end_us => {
                env.line("session over: Bluetooth off");
                radio.close();
                self.closing = Some(now + CLOSE_MS * 1000);
            }
            Some(_) if radio.is_off() => return true,
            Some(until) if now > until => {
                env.line(&format!("power off not done {CLOSE_MS} ms after the session"));
                radio.fail("power off");
                return true;
            }
            _ => {}
        }
        let closing = self.closing.is_some();
        env.idle(radio.port(), busy || closing);
        false
    }
}

/// The session's result, the owner's last line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub failed: Option<&'static str>,
    pub on: u32,
    pub off: u32,
    pub scans: u32,
    /// The UART's counters since attach.
    pub overrun: Option<u64>,
    pub framing: Option<u64>,
}

impl Verdict {
    /// The first failure; else a power-on without its power-off, unread counters or an overrun.
    /// A session that never powered Bluetooth on took no UART and has no counters.
    pub fn failure(&self) -> Option<&'static str> {
        self.failed.or(if self.on != self.off {
            Some("power off")
        } else {
            match (self.overrun, self.framing) {
                (Some(0), Some(_)) => None,
                (Some(_), Some(_)) => Some("overrun"),
                (None, None) if self.on == 0 => None,
                _ => Some("uart counters"),
            }
        })
    }
    pub fn passed(&self) -> bool {
        self.failure().is_none()
    }
    /// `session PASS on=N off=N scans=S framing=F` (a pass has no overrun) or `session FAIL at STEP
    /// on=N off=M scans=S`: one console row with the owner's prefix.
    pub fn line(&self) -> String {
        match self.failure() {
            None => format!(
                "session PASS on={} off={} scans={} framing={}",
                self.on,
                self.off,
                self.scans,
                self.framing.unwrap_or(0)
            ),
            Some(step) => format!("session FAIL at {step} on={} off={} scans={}", self.on, self.off, self.scans),
        }
    }
}
