//! The phone's Bluetooth owner after the WCN3990 start-up (phone/plans/bluetooth.md, stage 6).
//!
//! qca-bt starts the controller and hands over its [`Link`]; from there the owner runs the shared
//! service of `oscar-bluetooth-control`: [`HostBackend`] (bt-host) over [`PhoneLink`], wrapped in
//! a [`Controller`], polled from one loop. [`run`] is the first image's finite use of it, through
//! the service's own requests as a managing client would make them: wait for power on (the
//! host's start-up), one Discover with a passive LE-only configuration of [`SCAN_MS`], read its
//! pages, then SetPower(false), which resets the controller and leaves it idle. The caller then
//! shuts the chip down (pre-shutdown command and power-off byte).
//!
//! Receive only. Discovery is configured passive with no inquiry, and [`PhoneLink`] passes only
//! the commands of start-up, the event masks, the random address and a passive scan; any other
//! command, and all ACL data, is refused and fails the run. Nothing advertises, connects or sends
//! a scan request.
//!
//! Privacy (plan section 5): discovery holds nearby devices' addresses and names in memory, in
//! the backend and in the pages read here. Nothing of them is printed or kept: the output is
//! counts and signal strength only, as bt-host's `ScanSummary` gives them. [`Summary`] holds no
//! address, name or advertising data, and the device list is cleared by the power-off.
#![no_std]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use bt_host::{
    DiscoveryConfig,
    hci::{Event, PacketType as HciType, op},
    host::Rssi,
};
use oscar_bluetooth_control::{
    BackendKind, DiscoverRequest, DiscoveryState, MAX_DISCOVERED, Power, Transport,
    host::{self, HostBackend, Link as _, Notice},
    service::{Authority, Backend, Controller},
    wire::{Reply, Request},
};
use qca_bt::{
    h4::PacketType,
    link::{Link, LinkError},
    port::Port,
};

/// Length of the passive LE scan.
pub const SCAN_MS: u32 = 5000;
/// From the first poll to the host's start-up being done (stage 3: about 15 ms).
const READY_MS: u64 = 2000;
/// Beyond [`SCAN_MS`], for the scan's commands and the disable.
const SCAN_SLACK_MS: u64 = 2000;
/// For the power-off's reset and start-up.
const POWER_OFF_MS: u64 = 1000;

/// What every discovery here runs: LE only, passive (LE_Scan_Type 0: no scan requests), no
/// inquiry. Interval and window as bt-host's default (60 ms, 30 ms).
pub fn passive() -> DiscoveryConfig {
    DiscoveryConfig { le_ms: SCAN_MS, active: false, inquiry_length: 0, ..DiscoveryConfig::new() }
}

/// The commands this owner lets reach the controller. None of them makes the radio transmit.
fn receive_only(kind: HciType, p: &[u8]) -> bool {
    if kind != HciType::Command || p.len() < 3 || p[2] as usize != p.len() - 3 {
        return false;
    }
    match u16::from_le_bytes([p[0], p[1]]) {
        op::RESET
        | op::READ_LOCAL_VERSION_INFORMATION
        | op::READ_BD_ADDR
        | op::READ_BUFFER_SIZE
        | op::LE_READ_BUFFER_SIZE
        | op::SET_EVENT_MASK
        | op::LE_SET_EVENT_MASK
        | op::LE_SET_RANDOM_ADDRESS
        | op::LE_SET_SCAN_ENABLE => true,
        // LE_Scan_Type first: 0 passive; 1 active sends scan requests.
        op::LE_SET_SCAN_PARAMETERS => p.get(3) == Some(&0),
        _ => false,
    }
}

/// What [`PhoneLink`] saw. No address or data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkCounts {
    /// Packets refused by the receive-only rule, and the first one's opcode (0 for ACL).
    pub refused: u32,
    pub first_refused: Option<u16>,
    /// Packets dropped because the link's queue was full.
    pub queue_full: u32,
    /// Reports in LE Advertising Report events, and those events.
    pub advertising_reports: u32,
    pub advertising_events: u32,
    /// LE_Set_Random_Address was sent.
    pub random_address_sent: bool,
    /// The random source failed at least once.
    pub random_failed: bool,
    /// The first error of the link or the UART under it.
    pub error: Option<String>,
}

/// bluetooth-control's [`host::Link`] over the qca-bt link: packets without H4 type bytes, in-band
/// sleep inside. Refuses every packet but the receive-only commands, and counts advertising
/// reports as they pass. `random` fills its buffer from the kernel's entropy and says whether it
/// could.
pub struct PhoneLink<'a, P: Port, R: FnMut(&mut [u8]) -> bool> {
    link: &'a mut Link<P>,
    random: R,
    pub counts: LinkCounts,
}

impl<'a, P: Port, R: FnMut(&mut [u8]) -> bool> PhoneLink<'a, P, R>
where
    P::Error: core::fmt::Debug,
{
    pub fn new(link: &'a mut Link<P>, random: R) -> Self {
        Self { link, random, counts: LinkCounts::default() }
    }
    pub fn port(&mut self) -> &mut P {
        self.link.port()
    }
    pub fn now_ns(&mut self) -> u64 {
        self.link.port().now_us().saturating_mul(1000)
    }
    /// Keeps the first error; from then on the link is not used and [`host::Link::failed`] is true.
    fn latch(&mut self, e: LinkError<P::Error>) {
        if self.counts.error.is_none() {
            self.counts.error = Some(format!("{e:?}"));
        }
    }
}

impl<P: Port, R: FnMut(&mut [u8]) -> bool> host::Link for PhoneLink<'_, P, R>
where
    P::Error: core::fmt::Debug,
{
    fn send(&mut self, kind: HciType, packet: &[u8]) -> bool {
        if !receive_only(kind, packet) {
            self.counts.refused += 1;
            if self.counts.first_refused.is_none() {
                self.counts.first_refused = Some(if kind == HciType::Command && packet.len() >= 2 {
                    u16::from_le_bytes([packet[0], packet[1]])
                } else {
                    0
                });
            }
            return false;
        }
        if self.counts.error.is_some() {
            return false;
        }
        match self.link.send(PacketType::Command, packet) {
            Ok(()) => {
                if u16::from_le_bytes([packet[0], packet[1]]) == op::LE_SET_RANDOM_ADDRESS {
                    self.counts.random_address_sent = true;
                }
                true
            }
            Err(LinkError::QueueFull) => {
                self.counts.queue_full += 1;
                false
            }
            Err(e) => {
                self.latch(e);
                false
            }
        }
    }
    fn recv(&mut self) -> Option<(HciType, Vec<u8>)> {
        while self.counts.error.is_none() {
            match self.link.recv() {
                Ok(Some((PacketType::Event, bytes))) => {
                    if let Ok(Event::LeAdvertisingReport(r)) = Event::parse(&bytes) {
                        self.counts.advertising_events += 1;
                        self.counts.advertising_reports += r.count() as u32;
                    }
                    return Some((HciType::Event, bytes));
                }
                Ok(Some((PacketType::Acl, bytes))) => return Some((HciType::Acl, bytes)),
                // Nothing else is for the host.
                Ok(Some(_)) => {}
                Ok(None) => return None,
                Err(e) => self.latch(e),
            }
        }
        None
    }
    fn random(&mut self, out: &mut [u8]) {
        if !(self.random)(out) {
            self.counts.random_failed = true;
            // All zeros: no random static address can be made of it, so none is set.
            out.fill(0);
        }
    }
    /// The latched link or UART error.
    fn failed(&self) -> bool {
        self.counts.error.is_some()
    }
}

/// What one discovery found, as counts. Holds no address, name or advertising data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    /// From the Discover request to the state Complete.
    pub elapsed_ms: u64,
    /// LE advertising reports received while it ran.
    pub reports: u32,
    /// Distinct LE devices (address type and address), as discovery keeps them.
    pub devices: u32,
    /// The discovery's table was full; more devices were not counted.
    pub capped: bool,
    /// Over the devices, each at the strongest signal it was heard with. The median is the lower
    /// middle value when the count is even, as in bt-host's `ScanSummary`.
    pub rssi: Option<Rssi>,
    /// Devices heard without a usable RSSI.
    pub no_rssi: u32,
    /// BR/EDR devices: must be 0, as no inquiry runs.
    pub classic: u32,
}

impl Summary {
    pub fn line(&self) -> String {
        let devices = if self.capped { format!("at least {}", self.devices) } else { format!("{}", self.devices) };
        let mut s =
            format!("scan {} ms, passive: {} advertising reports, {devices} devices", self.elapsed_ms, self.reports);
        if let Some(r) = self.rssi {
            s.push_str(&format!(", RSSI min/median/max {}/{}/{} dBm", r.min, r.median, r.max));
        }
        if self.no_rssi > 0 {
            s.push_str(&format!(", {} without RSSI", self.no_rssi));
        }
        s
    }
}

fn rssi_of(mut values: Vec<i8>) -> Option<Rssi> {
    values.sort_unstable();
    let min = *values.first()?;
    let max = *values.last()?;
    Some(Rssi { min, median: values[(values.len() - 1) / 2], max })
}

/// The caller's side of the loop.
pub trait Env<P: Port> {
    /// Nothing to do until something arrives: yield the CPU (phone) or move the clock (tests).
    fn idle(&mut self, port: &mut P);
    /// One console line (the kernel adds the program's prefix).
    fn line(&mut self, text: &str);
    /// Answer `bluetooth/control` clients, if this run has any.
    fn serve<B: Backend>(&mut self, controller: &mut Controller<B>) {
        let _ = controller;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The host's start-up finished (power on).
    pub ready: bool,
    pub summary: Option<Summary>,
    /// SetPower(false) finished: the controller was reset and is idle.
    pub powered_off: bool,
    pub link: LinkCounts,
    /// The first failure, as the result line names it.
    pub failed: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    PowerOn { deadline: u64 },
    Scan { since: u64, deadline: u64, generation: u64 },
    PowerOff { deadline: u64 },
}

const MS: u64 = 1_000_000;

/// Power on, one passive discovery, power off, through the service. `link` is the qca-bt link
/// after start-up; `begin_us` the port time of the first UART byte, for the HCI ready line.
pub fn run<P, R, E>(link: &mut Link<P>, random: R, env: &mut E, begin_us: u64) -> Outcome
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool,
    E: Env<P>,
{
    let backend =
        HostBackend::new(PhoneLink::new(link, random), BackendKind::QualcommWcn3990, None).with_discovery(passive());
    let mut c = Controller::new(backend);
    let mut out = Outcome::default();
    let start = c.backend().link().now_ns();
    let mut phase = Phase::PowerOn { deadline: start + READY_MS * MS };
    let mut discovered = None;
    loop {
        let now = c.backend().link().now_ns();
        c.backend().poll(now);
        // Host, link and receive-only failures end the run; the others still power off.
        let mut fatal = false;
        for notice in c.backend().notices() {
            match notice {
                Notice::Ready(info) if !out.ready => {
                    out.ready = true;
                    let v = info.version;
                    env.line(&format!(
                        "HCI {} rev {:04x}, LMP {} sub {:04x}, manufacturer {:04x}",
                        v.hci_version, v.hci_subversion, v.lmp_version, v.lmp_subversion, v.company_id
                    ));
                    env.line(&format!(
                        "LE ACL {} bytes x {}{}",
                        info.le_buffer.acl_length,
                        info.le_buffer.acl_packets,
                        if info.shared_buffers { " (shared buffers)" } else { "" }
                    ));
                    env.line(&format!(
                        "HCI ready {} ms after the first UART byte",
                        (now / 1000).saturating_sub(begin_us) / 1000
                    ));
                }
                // The power-off's start-up.
                Notice::Ready(_) => {}
                Notice::Discovered { le, classic } => discovered = Some((le, classic)),
                // A failed link is reported below with its error.
                Notice::Failed(f) => {
                    if !c.backend().link().failed() {
                        env.line(&format!("host failed at {:?}: {:?}", f.step, f.kind));
                        out.failed.get_or_insert("host");
                    }
                    fatal = true;
                }
            }
        }
        env.serve(&mut c);
        let counts = &c.backend().link().counts;
        if counts.refused > 0 {
            env.line(&format!(
                "refused {} packets that are not receive-only, first opcode {:04x}",
                counts.refused,
                counts.first_refused.unwrap_or(0)
            ));
            out.failed.get_or_insert("receive-only rule");
            fatal = true;
        }
        if let Some(e) = &counts.error {
            env.line(&format!("link failed {e}"));
            out.failed.get_or_insert("link");
            fatal = true;
        }
        if fatal {
            break;
        }
        match phase {
            Phase::PowerOn { deadline } => {
                if c.status().power == Power::On {
                    if !c.backend().link().counts.random_address_sent {
                        env.line(if c.backend().link().counts.random_failed {
                            "no kernel entropy for the random address"
                        } else {
                            "random address not set"
                        });
                        out.failed = Some("random address");
                        break;
                    }
                    let request = Request::Discover(DiscoverRequest { generation: 0, cursor: 0 });
                    match c.handle(Authority::Manage, request, now) {
                        Ok(Reply::Discover(page)) if page.state == DiscoveryState::Running => {
                            let deadline = now + (SCAN_MS as u64 + SCAN_SLACK_MS) * MS;
                            phase = Phase::Scan { since: now, deadline, generation: page.generation };
                        }
                        other => {
                            env.line(&format!("Discover refused {:?}", other.map(|_| ())));
                            out.failed = Some("discover");
                            break;
                        }
                    }
                } else if now > deadline {
                    env.line(&format!("host start-up not done in {READY_MS} ms"));
                    out.failed = Some("time");
                    break;
                }
            }
            Phase::Scan { since, deadline, generation } => match c.status().discovery {
                DiscoveryState::Complete => {
                    let Some(summary) = summarise(&mut c, generation, now) else {
                        env.line("discovery pages refused");
                        out.failed = Some("discover");
                        break;
                    };
                    let reports = c.backend().link().counts.advertising_reports;
                    let summary = Summary { elapsed_ms: (now - since) / MS, reports, ..summary };
                    env.line(&summary.line());
                    if discovered.is_none_or(|(le, classic)| le != summary.devices as usize || classic != 0) {
                        env.line(&format!("discovery notice differs: {discovered:?}"));
                        out.failed.get_or_insert("scan");
                    } else if summary.classic != 0 {
                        out.failed.get_or_insert("scan");
                    } else if summary.reports == 0 {
                        // With devices nearby, none heard is the radio or its clock (plan stage 6).
                        out.failed.get_or_insert("no advertising report");
                    }
                    out.summary = Some(summary);
                    match c.handle(Authority::Manage, Request::SetPower(false), now) {
                        Ok(Reply::Status(_)) => phase = Phase::PowerOff { deadline: now + POWER_OFF_MS * MS },
                        other => {
                            env.line(&format!("SetPower(false) refused {:?}", other.map(|_| ())));
                            out.failed.get_or_insert("power off");
                            break;
                        }
                    }
                }
                DiscoveryState::Failed => {
                    env.line("discovery failed");
                    out.failed = Some("scan");
                    break;
                }
                _ if now > deadline => {
                    env.line(&format!("discovery not complete in {} ms", SCAN_MS as u64 + SCAN_SLACK_MS));
                    out.failed = Some("scan time");
                    break;
                }
                _ => {}
            },
            Phase::PowerOff { deadline } => {
                if c.status().power == Power::Off {
                    out.powered_off = true;
                    env.line("power off: controller reset, idle");
                    break;
                } else if now > deadline {
                    env.line(&format!("power off not done in {POWER_OFF_MS} ms"));
                    out.failed.get_or_insert("power off");
                    break;
                }
            }
        }
        let port = c.backend().link().port();
        env.idle(port);
    }
    out.link = c.backend().link().counts.clone();
    out
}

/// Reads every page of `generation` and keeps only counts and signal strengths.
fn summarise<B: Backend>(c: &mut Controller<B>, generation: u64, now: u64) -> Option<Summary> {
    let mut rssi = Vec::new();
    let (mut devices, mut classic, mut no_rssi) = (0u32, 0u32, 0u32);
    let mut cursor = 0;
    loop {
        let request = Request::Discover(DiscoverRequest { generation, cursor });
        let Ok(Reply::Discover(page)) = c.handle(Authority::Manage, request, now) else { return None };
        for d in &page.entries {
            if d.id.transport == Transport::Classic {
                classic += 1;
                continue;
            }
            devices += 1;
            match d.rssi {
                Some(v) => rssi.push(v),
                None => no_rssi += 1,
            }
        }
        match page.next_cursor {
            Some(next) if next > cursor => cursor = next,
            _ => break,
        }
    }
    Some(Summary {
        elapsed_ms: 0,
        reports: 0,
        devices,
        capped: (devices + classic) as usize >= MAX_DISCOVERED,
        rssi: rssi_of(rssi),
        no_rssi,
        classic,
    })
}

#[cfg(test)]
mod tests;
