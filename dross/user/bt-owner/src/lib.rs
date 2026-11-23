//! The phone's Bluetooth owner after the WCN3990 start-up (phone/plans/bluetooth.md, stage 6).
//!
//! qca-bt starts the controller and hands over its [`Link`]; from there the owner runs the shared
//! service of `oscar-bluetooth-control`: [`Phone`] (bt-host's [`HostBackend`] over [`PhoneLink`]),
//! wrapped in a [`Controller`], polled from one loop. Two finite uses of it:
//!
//! - [`run`] (btcheck stage 4) drives the service itself, as a managing client would: wait for
//!   power on (the host's start-up), one Discover with a passive LE-only configuration of
//!   [`SCAN_MS`], read its pages, then SetPower(false), which resets the controller and leaves it
//!   idle.
//! - [`Serve`] (btcheck stage 5) leaves that to a client of `bluetooth/control` through the
//!   broker: the host starts with the radio off, and the client powers it on, discovers and powers
//!   it off. The owner ends when the client has done that and gone, or at [`SESSION_MS`], powering
//!   off itself if the client did not.
//!
//! Either way the caller then shuts the chip down (pre-shutdown command and power-off byte).
//!
//! [`radio`] is the long-lived owner (btd): one process for a whole session, the controller
//! powered only while Bluetooth is on, with the same service, refusals and link.
//!
//! Receive only, at two levels. [`Phone`] refuses Pair, Confirm, Connect and Disconnect with
//! Denied before the host sees them, and its discovery is passive with no inquiry; no request can
//! ask for an active scan. Under it, [`PhoneLink`] passes only the commands of start-up, the event
//! masks, the random address and a passive scan; any other command, and all ACL data, is refused
//! and fails the run. Nothing advertises, connects or sends a scan request.
//!
//! Privacy (plan section 5): discovery holds nearby devices' addresses and names in memory, in
//! the backend and in the pages read here or by a client. Nothing of them is printed or kept: the
//! output is counts and signal strength only, from the discovery's own counts (bt-host's
//! `DiscoveryComplete`, passed on in bluetooth-control's `Notice::Discovered`) and the number of
//! devices in the pages. [`Summary`] holds no address, name or advertising data, and the device
//! list is cleared by the power-off.
#![no_std]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use bt_host::{
    DiscoveryConfig, RssiHistogram,
    hci::{self, PacketType as HciType, op},
    sco,
};
use oscar_bluetooth_control::{
    BackendKind, Description, DeviceId, DiscoverRequest, DiscoveryState, Error, MAX_DISCOVERED, Name, Pairing, Power,
    Result as BtResult, Transport, PairingState, flag,
    host::{self, HostBackend, Link as _, Notice},
    operation,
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
/// [`Serve`]: from the first UART byte to the end of the client's session. A session takes about
/// 5.5 s after HCI ready (1.2 s): power on, the scan, the pages, power off. With the forced
/// power-off and the shutdown after it, the owner is done within 11.5 s of the first byte.
pub const SESSION_MS: u64 = 8500;

/// What every discovery here runs: LE only, passive (LE_Scan_Type 0: no scan requests), no
/// inquiry. Interval and window as bt-host's default (60 ms, 30 ms).
pub fn passive() -> DiscoveryConfig {
    DiscoveryConfig { le_ms: SCAN_MS, active: false, inquiry_length: 0, ..DiscoveryConfig::new() }
}

/// What a discovery through the service runs: a passive LE scan (no scan requests) and a BR/EDR
/// inquiry, so the classic devices nearby — a headset among them — can be offered to the user. An
/// inquiry pages the air, so it happens only when a client asks for a discovery with the management
/// admission Settings has; nothing discovers by itself.
pub fn user_discovery() -> DiscoveryConfig {
    DiscoveryConfig { inquiry_length: 4, ..passive() }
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
    /// LE_Set_Random_Address was sent.
    pub random_address_sent: bool,
    /// The random source failed at least once.
    pub random_failed: bool,
    /// The first error of the link or the UART under it.
    pub error: Option<String>,
}

/// Where a [`PhoneLink`] finds the qca-bt link: borrowed for one finite run (btcheck), or owned for
/// one power-on of the long-lived owner ([`radio`]), which takes it back for the shutdown.
pub trait Hold {
    type Port: Port;
    /// None once the link has been taken back.
    fn get(&mut self) -> Option<&mut Link<Self::Port>>;
}
impl<P: Port> Hold for &mut Link<P> {
    type Port = P;
    fn get(&mut self) -> Option<&mut Link<P>> {
        Some(&mut **self)
    }
}
impl<P: Port> Hold for Option<Link<P>> {
    type Port = P;
    fn get(&mut self) -> Option<&mut Link<P>> {
        self.as_mut()
    }
}

/// bluetooth-control's [`host::Link`] over the qca-bt link: packets without H4 type bytes, in-band
/// sleep inside. Refuses every packet but the receive-only commands. `random` fills its buffer from the kernel's entropy and says whether it
/// could.
pub struct PhoneLink<K, R> {
    link: K,
    random: R,
    pub counts: LinkCounts,
    /// The classic packets the LE host could not use, waiting for the headset session.
    classic_in: Vec<(u8, Vec<u8>)>,
    /// Whether a classic session is running: the only time its packets may pass.
    classic: bool,
    /// Whether a user-requested discovery may inquire (page the air for classic devices).
    inquiry: bool,
}

impl<K: Hold, R> PhoneLink<K, R>
where
    <K::Port as Port>::Error: core::fmt::Debug,
{
    pub fn new(link: K, random: R) -> Self {
        Self { link, random, counts: LinkCounts::default(), classic_in: Vec::new(), classic: false, inquiry: false }
    }
    /// Keeps the first error; from then on the link is not used and [`host::Link::failed`] is true.
    fn latch(&mut self, e: LinkError<<K::Port as Port>::Error>) {
        if self.counts.error.is_none() {
            self.counts.error = Some(format!("{e:?}"));
        }
    }
}

impl<P: Port, R> PhoneLink<&mut Link<P>, R> {
    pub fn port(&mut self) -> &mut P {
        self.link.port()
    }
    pub fn now_ns(&mut self) -> u64 {
        self.link.port().now_us().saturating_mul(1000)
    }
}

impl<P: Port, R> PhoneLink<Option<Link<P>>, R> {
    /// The port, while the link is here.
    pub fn port(&mut self) -> Option<&mut P> {
        self.link.as_mut().map(Link::port)
    }
    /// The link, for the shutdown; nothing is sent or received after this.
    pub fn take(&mut self) -> Option<Link<P>> {
        self.link.take()
    }
}

impl<K: Hold, R: FnMut(&mut [u8]) -> bool> Classic for PhoneLink<K, R>
where
    <K::Port as Port>::Error: core::fmt::Debug,
{
    fn classic_take(&mut self) -> Vec<(u8, Vec<u8>)> {
        core::mem::take(&mut self.classic_in)
    }
    fn classic_send(&mut self, packet: &[u8]) -> bool {
        let Some((&tag, body)) = packet.split_first() else { return false };
        let kind = match tag {
            1 => HciType::Command,
            2 => HciType::Acl,
            4 => HciType::Event,
            _ => return false,
        };
        host::Link::send(self, kind, body)
    }
    fn classic_enable(&mut self, on: bool) {
        self.classic = on;
        if !on {
            self.classic_in.clear();
        }
    }
    fn allow_inquiry(&mut self, on: bool) {
        self.inquiry = on;
    }
    fn classic_now_ms(&mut self) -> u64 {
        // The UART's clock is the only time a session needs, and it is available while the link is
        // held; without it, no deadline runs rather than a wrong one.
        match self.link.get() {
            Some(link) => link.port().now_us() / 1000,
            None => 0,
        }
    }
}

impl<K: Hold, R: FnMut(&mut [u8]) -> bool> host::Link for PhoneLink<K, R>
where
    <K::Port as Port>::Error: core::fmt::Debug,
{
    fn send(&mut self, kind: HciType, packet: &[u8]) -> bool {
        let classic = self.classic
            && match kind {
                HciType::Command if packet.len() >= 2 => {
                    classic_command(u16::from_le_bytes([packet[0], packet[1]]))
                }
                HciType::Acl => true,
                _ => false,
            };
        let inquiry = self.inquiry
            && kind == HciType::Command
            && packet.len() >= 2
            && matches!(
                u16::from_le_bytes([packet[0], packet[1]]),
                op::WRITE_INQUIRY_MODE | op::INQUIRY | op::INQUIRY_CANCEL
            );
        if !(receive_only(kind, packet) || classic || inquiry) {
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
        let Some(link) = self.link.get() else { return false };
        match link.send(PacketType::Command, packet) {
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
            let link = self.link.get()?;
            match link.recv() {
                Ok(Some((kind @ (PacketType::Event | PacketType::Acl), bytes))) => {
                    let hci_kind = if kind == PacketType::Event { HciType::Event } else { HciType::Acl };
                    if self.classic && classic_packet(hci_kind, &bytes) {
                        // The headset session's; the LE host never sees it.
                        if self.classic_in.len() < 32 {
                            let tag = if kind == PacketType::Event { HciType::Event as u8 } else { HciType::Acl as u8 };
                            self.classic_in.push((tag, bytes));
                        }
                        continue;
                    }
                    return Some((hci_kind, bytes));
                }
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

/// The classic side of the link: the packets the LE host cannot use, handed on to the one headset
/// session that needs them, and its packets on the way out.
pub trait Classic {
    /// The classic packets the controller delivered (H4 type byte first) since the last call.
    fn classic_take(&mut self) -> Vec<(u8, Vec<u8>)>;
    /// Sends one packet of a classic session, its H4 type byte first. False if it could not go.
    fn classic_send(&mut self, packet: &[u8]) -> bool;
    /// The port's clock, in milliseconds.
    fn classic_now_ms(&mut self) -> u64;
    /// Opens or closes the classic allow-list: while open, a classic session's packets may go out
    /// and the packets it needs come to it rather than to the LE host.
    fn classic_enable(&mut self, on: bool);
    /// Allows the inquiry commands: a discovery the user asked for pages the air to offer the
    /// classic devices nearby. Off for every other run, which is what keeps an unattended boot from
    /// transmitting.
    fn allow_inquiry(&mut self, on: bool);
}

/// The commands a classic session may send: the ones a page, a key, an authentication, a pairing,
/// a disconnection and the eSCO link need, and nothing else. The receive-only rule still holds for
/// every other packet.
fn classic_command(opcode: u16) -> bool {
    matches!(
        opcode,
        op::CREATE_CONNECTION
            | op::ACCEPT_CONNECTION_REQUEST
            | op::REJECT_CONNECTION_REQUEST
            | op::AUTHENTICATION_REQUESTED
            | op::LINK_KEY_REQUEST_REPLY
            | op::LINK_KEY_REQUEST_NEGATIVE_REPLY
            | op::USER_CONFIRMATION_REQUEST_REPLY
            | op::USER_CONFIRMATION_REQUEST_NEGATIVE_REPLY
            | op::IO_CAPABILITY_REQUEST_REPLY
            | op::WRITE_SIMPLE_PAIRING_MODE
            | op::DISCONNECT
            | sco::op::SETUP_SYNCHRONOUS_CONNECTION
            | op::RESET
            | op::SET_EVENT_MASK
            | op::READ_LOCAL_VERSION_INFORMATION
            | op::READ_BD_ADDR
            | op::READ_BUFFER_SIZE
    )
}

/// Whether a packet belongs to the classic session rather than the LE host: a classic event, an
/// answer about a synchronous connection, or ACL data (which in this mode is the AT channel).
fn classic_packet(kind: HciType, packet: &[u8]) -> bool {
    match kind {
        HciType::Acl => true,
        HciType::Event => match hci::Event::parse(packet) {
            Ok(event) => {
                bt_host::classic::handles(&event)
                    || matches!(
                        event,
                        hci::Event::Other { code: sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE, .. }
                            | hci::Event::Other { code: sco::event_code::SYNCHRONOUS_CONNECTION_CHANGED, .. }
                    )
            }
            Err(_) => false,
        },
        _ => false,
    }
}

/// bluetooth-control's backend on this phone: bt-host over the link.
///
/// With no headset selected it is what it always was: a passive LE-only discovery, with Pair,
/// Confirm, Connect and Disconnect refused with Denied (and counted) before the host sees them.
///
/// With one selected — `%headset-peer`, and the bond the store holds — its one classic peer is the
/// headset: `Pair` on that device runs the secure simple pairing the user asked for, `Confirm`
/// answers a comparison, `Forget` drops the bond, and turning Bluetooth on pages it with its stored
/// key. Nothing else is admitted, and the session is the control path only: it never asks for audio.
pub struct Phone<L: host::Link + Classic> {
    host: HostBackend<L>,
    /// Requests refused with Denied.
    pub denied: u32,
    /// The one classic peer: the device the user chose out of a discovery (Pair or Connect), or the
    /// bond the store holds at power-on. Never an address from configuration.
    headset_peer: Option<[u8; 6]>,
    headset_bond: Option<[u8; 16]>,
    /// The session, while one runs.
    session: Option<headset::Session>,
    /// Its console lines, until the owner prints them.
    lines: Vec<String>,
    /// A key the controller made, for the owner to store, and whether it has been stored yet.
    new_bond: Option<([u8; 6], [u8; 16], u8)>,
    /// The key is waiting for the owner's answer about the store, and is the bond only once that
    /// answer says it was stored.
    bond_unconfirmed: bool,
    pending_bond: Option<[u8; 16]>,
    /// The owner should drop the stored bond.
    forget_bond: bool,
    /// A session was started and failed; it is not restarted until the owner asks again.
    failed: bool,
}

impl<L: host::Link + Classic> Phone<L> {
    pub fn new(link: L) -> Self {
        Self::with_discovery(link, passive())
    }
    /// [`Phone::new`] passes [`passive`]; tests pass others, to show the link refusing them.
    fn with_discovery(mut link: L, config: DiscoveryConfig) -> Self {
        // An inquiry is a transmission: it is allowed only when this owner's discovery was
        // configured to run one, which is the user's own Discover through the service.
        link.allow_inquiry(config.inquiry_length > 0);
        Self {
            host: HostBackend::new(link, BackendKind::QualcommWcn3990, None).with_discovery(config),
            denied: 0,
            headset_peer: None,
            headset_bond: None,
            session: None,
            lines: Vec::new(),
            new_bond: None,
            bond_unconfirmed: false,
            pending_bond: None,
            forget_bond: false,
            failed: false,
        }
    }

    /// The bond the store holds, if any: its address is the peer the user chose in an earlier
    /// session, and it is the only address this owner will page without a new choice. Nothing here
    /// comes from configuration.
    pub fn set_bond(&mut self, bond: Option<([u8; 6], [u8; 16])>) {
        match bond {
            Some((peer, key)) => {
                self.headset_peer = Some(peer);
                self.headset_bond = Some(key);
                self.failed = false;
            }
            None => {
                self.headset_peer = None;
                self.headset_bond = None;
            }
        }
    }

    /// Whether this device is one the current discovery heard as a classic (BR/EDR) device: the only
    /// devices `Pair` and `Connect` accept.
    fn discovered_classic(&self, address: [u8; 6]) -> bool {
        let (state, devices) = self.host.discovery();
        state == DiscoveryState::Complete
            && devices.iter().any(|d| d.id.transport == Transport::Classic && d.id.address == address)
    }

    /// The owner's answer about a Forget: a key still in the store is still a bond, so this owner
    /// keeps the device forgotten for this run and stops rather than page it again.
    pub fn bond_dropped(&mut self, removed: bool) {
        if removed {
            return;
        }
        self.headset_bond = None;
        self.headset_peer = None;
        self.failed = true;
        self.lines.push(String::from(
            "headset: the stored key could not be removed; nothing connects until the store is repaired",
        ));
    }

    /// The owner's answer: a key it could not store is not a bond.
    pub fn bond_stored(&mut self, stored: bool) {
        if !self.bond_unconfirmed {
            return;
        }
        self.bond_unconfirmed = false;
        if stored {
            // The store has it: now, and only now, is the device paired.
            self.headset_bond = self.pending_bond.take();
            self.lines.push(String::from("headset: the link key is stored"));
        } else {
            self.pending_bond = None;
            // Nothing was kept, so nothing is paired: the next attempt pairs again, and the stored
            // key this session used is not replaced by one that would be lost.
            self.headset_bond = None;
            self.headset_peer = None;
            self.failed = true;
            self.lines.push(String::from("headset: the key could not be stored; nothing is paired"));
        }
    }

    /// The console lines of the headset session since the last call.
    pub fn headset_lines(&mut self) -> Vec<String> {
        core::mem::take(&mut self.lines)
    }

    /// A link key the controller made during a pairing, for the owner to store, once.
    pub fn take_new_bond(&mut self) -> Option<([u8; 6], [u8; 16], u8)> {
        self.new_bond.take()
    }

    /// Whether the owner should drop its stored bond (a Forget).
    pub fn take_forget(&mut self) -> bool {
        core::mem::take(&mut self.forget_bond)
    }

    /// Drives the session: its packets in and out, its deadlines, and the key it made.
    pub fn headset_poll(&mut self, now_ms: u64) {
        let Some(peer) = self.headset_peer else { return };
        let powered = self.host.power() == Power::On;
        if !powered {
            // Off: the session goes with the controller.
            if self.session.take().is_some() {
                self.host.link().classic_enable(false);
                self.lines.push(String::from("headset: Bluetooth off"));
            }
            return;
        }
        if self.session.is_none()
            && !self.failed
            && let Some(key) = self.headset_bond
        {
            self.start_session(peer, bt_host::classic::Admission::Bond(key));
        }
        let Some(session) = self.session.as_mut() else { return };
        for (kind, bytes) in <L as Classic>::classic_take(&mut self.host.link()) {
            session.packet(kind, &bytes, now_ms);
        }
        session.tick(now_ms);
        // What the session wants to send goes out on the link, in the order it wants it.
        for packet in session.out() {
            if !<L as Classic>::classic_send(&mut self.host.link(), &packet) {
                self.lines.push(String::from("headset: a packet could not be sent"));
                break;
            }
        }
        for line in session.lines() {
            self.lines.push(line);
        }
        if let Some((key, key_type)) = session.take_bond() {
            // Held as a candidate only: `headset_bond` is set once the owner says the key reached
            // the store.
            self.new_bond = Some((peer, key, key_type));
            self.pending_bond = Some(key);
            self.bond_unconfirmed = true;
        }
        if session.ended() {
            if let Some(step) = session.verdict() {
                self.lines.push(format!("headset session failed at {step}"));
                self.failed = true;
            }
            self.session = None;
            self.host.link().classic_enable(false);
        }
    }

    fn start_session(&mut self, peer: [u8; 6], admission: bt_host::classic::Admission) {
        match headset::Session::new(headset::Config { peer, admission, session_ms: headset::SESSION_MS }) {
            Ok(mut session) => {
                session.start(self.host.link().classic_now_ms());
                self.lines.push(String::from(if admission == bt_host::classic::Admission::Pair {
                    "pairing with the selected headset"
                } else {
                    "connecting to the selected headset"
                }));
                self.host.link().classic_enable(true);
                self.session = Some(session);
            }
            Err(e) => {
                self.lines.push(format!("headset session refused: {e}"));
                self.failed = true;
            }
        }
    }

    /// The headset's device identifier.
    fn headset_id(peer: [u8; 6]) -> DeviceId {
        DeviceId { transport: Transport::Classic, address_type: 0, address: peer }
    }
    pub fn link(&mut self) -> &mut L {
        self.host.link()
    }
    pub fn poll(&mut self, now: u64) {
        self.host.poll(now)
    }
    pub fn notices(&mut self) -> Vec<Notice> {
        self.host.notices()
    }
    /// A procedure runs (start-up, a reset, a discovery): poll soon.
    pub fn busy(&self) -> bool {
        self.host.busy()
    }
    fn deny(&mut self) -> BtResult<()> {
        self.denied += 1;
        Err(Error::Denied)
    }
}

impl<L: host::Link + Classic> Backend for Phone<L> {
    fn description(&self) -> Description {
        let mut d = self.host.description();
        d.operations &= operation::DISCOVER | operation::POWER;
        d
    }
    fn power(&self) -> Power {
        self.host.power()
    }
    fn address(&self) -> Option<[u8; 6]> {
        self.host.address()
    }
    fn set_power(&mut self, on: bool, now: u64) -> BtResult<()> {
        self.host.set_power(on, now)
    }
    fn start_discovery(&mut self, now: u64) -> BtResult<()> {
        self.host.start_discovery(now)
    }
    fn discovery(&self) -> (DiscoveryState, &[oscar_bluetooth_control::Device]) {
        self.host.discovery()
    }
    fn pair(&mut self, id: DeviceId, now: u64) -> BtResult<()> {
        // Only a classic device the user has just discovered may be paired; an address from nowhere
        // is denied and counted.
        if id.transport != Transport::Classic || !self.discovered_classic(id.address) {
            return self.deny();
        }
        if self.session.is_some() {
            return Err(Error::WouldBlock);
        }
        if self.headset_peer == Some(id.address) && self.headset_bond.is_some() {
            // Paired already: Forget it first, which is where a changed key would be dropped.
            return Err(Error::BadState);
        }
        self.headset_peer = Some(id.address);
        self.headset_bond = None;
        self.failed = false;
        self.start_session(id.address, bt_host::classic::Admission::Pair);
        // The page and the pairing's first commands go out now, in this call.
        self.headset_poll(now / 1_000_000);
        Ok(())
    }
    fn confirm(&mut self, accept: bool, _: u64) -> BtResult<()> {
        if self.headset_peer.is_none() {
            // No headset was selected: there is nothing to confirm, and it is not this owner's to
            // do (as before this path existed).
            return self.deny();
        }
        let waiting = self.session.as_ref().and_then(|s| s.awaiting_confirmation()).is_some();
        if !waiting {
            return Err(Error::BadState);
        }
        let Some(session) = self.session.as_mut() else { return Err(Error::BadState) };
        session.confirm(accept, self.host.link().classic_now_ms()).map_err(|_| Error::BadState)?;
        Ok(())
    }
    fn forget(&mut self, id: DeviceId) -> BtResult<()> {
        // An LE device is the host's; the classic peer is this owner's one headset.
        if id.transport != Transport::Classic {
            return self.host.forget(id);
        }
        match self.headset_peer {
            Some(peer) if id.address == peer => {
                self.session = None;
                self.host.link().classic_enable(false);
                self.headset_bond = None;
                self.headset_peer = None;
                self.forget_bond = true;
                self.failed = false;
                Ok(())
            }
            Some(_) => self.deny(),
            None => self.deny(),
        }
    }
    fn devices(&self) -> Vec<oscar_bluetooth_control::Device> {
        let mut devices = self.host.devices();
        if let Some(peer) = self.headset_peer {
            let mut flags = 0;
            if self.headset_bond.is_some() {
                flags |= flag::PAIRED;
            }
            if self.session.as_ref().is_some_and(|s| s.channel_open()) {
                flags |= flag::CONNECTED;
            }
            devices.push(oscar_bluetooth_control::Device {
                id: Self::headset_id(peer),
                flags,
                rssi: None,
                appearance: 0,
                class: 0,
                name: Name::new("Headset"),
            });
        }
        devices
    }
    fn pairing(&self) -> Pairing {
        let Some(peer) = self.headset_peer else {
            // A pairing that failed has no peer left, and the caller must still see that it failed.
            return if self.failed {
                Pairing { state: PairingState::Failed, device: None, passkey: None }
            } else {
                Pairing::IDLE
            };
        };
        let device = Some(Self::headset_id(peer));
        match self.session.as_ref() {
            Some(session) => {
                if let Some(passkey) = session.awaiting_confirmation() {
                    // Both sides show it; only the user's Confirm accepts it.
                    Pairing { state: PairingState::ConfirmPasskey, device, passkey: Some(passkey) }
                } else if session.channel_open() || session.ready() {
                    Pairing { state: PairingState::Paired, device, passkey: None }
                } else if self.failed {
                    Pairing { state: PairingState::Failed, device, passkey: None }
                } else {
                    Pairing { state: PairingState::InProgress, device, passkey: None }
                }
            }
            None if self.headset_bond.is_some() => Pairing { state: PairingState::Paired, device, passkey: None },
            None if self.failed => Pairing { state: PairingState::Failed, device, passkey: None },
            None => Pairing::IDLE,
        }
    }

    fn connect(&mut self, id: DeviceId, now: u64) -> BtResult<()> {
        // A connection is to the device this phone has a bond for, and to nothing else.
        if id.transport != Transport::Classic || self.headset_bond.is_none() || self.headset_peer != Some(id.address) {
            return self.deny();
        }
        if self.session.is_some() {
            return Err(Error::WouldBlock);
        }
        self.failed = false;
        self.headset_poll(now / 1_000_000);
        Ok(())
    }
    fn disconnect(&mut self, _: DeviceId, _: u64) -> BtResult<()> {
        self.deny()
    }
    fn classic_bond_stored(&mut self, stored: bool) {
        self.bond_stored(stored);
    }
    fn classic_bond_dropped(&mut self, removed: bool) {
        self.bond_dropped(removed);
    }
    fn classic_poll(&mut self, now: u64) {
        self.headset_poll(now)
    }
    fn classic_lines(&mut self) -> Vec<String> {
        self.headset_lines()
    }
    fn take_classic_bond(&mut self) -> Option<([u8; 6], [u8; 16], u8)> {
        self.take_new_bond()
    }
    fn take_classic_forget(&mut self) -> bool {
        self.take_forget()
    }
}

/// What one discovery found, as counts. Holds no address, name or advertising data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    /// From the Discover request to the state Complete.
    pub elapsed_ms: u64,
    /// LE advertising reports the discovery took (scan enable to disable).
    pub reports: u32,
    /// Distinct LE devices (address type and address), as discovery keeps them.
    pub devices: u32,
    /// The discovery's table was full; more devices were not counted.
    pub capped: bool,
    /// RSSI over the reports, in bt-host's bins: exact minimum and maximum, the median to 5 dB
    /// (the lower middle report when the count is even).
    pub rssi: RssiHistogram,
    /// Reports without a usable RSSI.
    pub no_rssi: u32,
    /// BR/EDR devices: must be 0, as no inquiry runs.
    pub classic: u32,
}

impl Summary {
    pub fn line(&self) -> String {
        let devices = if self.capped { format!("at least {}", self.devices) } else { format!("{}", self.devices) };
        let mut s =
            format!("scan {} ms, passive: {} advertising reports, {devices} devices", self.elapsed_ms, self.reports);
        if let (Some(min), Some(median), Some(max)) = (self.rssi.min, self.rssi.median(), self.rssi.max) {
            s.push_str(&format!(", RSSI per report min/median/max {min}/{median}/{max} dBm (median to 5 dB)"));
        }
        if self.no_rssi > 0 {
            s.push_str(&format!(", {} without RSSI", self.no_rssi));
        }
        s
    }
}

/// The caller's side of the loop.
pub trait Env<P: Port> {
    /// Nothing to do until something arrives: yield the CPU (phone) or move the clock (tests).
    fn idle(&mut self, port: &mut P);
    /// One console line (the kernel adds the program's prefix).
    fn line(&mut self, text: &str);
    /// [`Serve`]: answer `bluetooth/control` clients; returns how many are connected.
    fn serve<B: Backend>(&mut self, controller: &mut Controller<B>) -> usize {
        let _ = controller;
        0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The host's start-up finished.
    pub ready: bool,
    /// From the first UART byte to the host's start-up being done.
    pub ready_ms: Option<u64>,
    pub summary: Option<Summary>,
    /// SetPower(false) finished: the controller was reset and is idle.
    pub powered_off: bool,
    pub link: LinkCounts,
    /// [`Serve`]: requests refused with Denied (pairing and connections).
    pub denied: u32,
    /// The first failure, as the result line names it.
    pub failed: Option<&'static str>,
}

const MS: u64 = 1_000_000;

/// A discovery's counts as `Notice::Discovered` gives them.
#[derive(Clone, Copy)]
struct Found {
    le: usize,
    classic: usize,
    reports: u32,
    rssi: RssiHistogram,
    no_rssi: u32,
}

type PhoneController<'a, P, R> = Controller<Phone<PhoneLink<&'a mut Link<P>, R>>>;

/// Moves packets, then reads the host's notices: prints the controller's lines at the first
/// Ready, keeps a discovery's counts, and reports a host failure. Then checks the link: a refused
/// packet or a link error ends the run. True if the run must end.
fn advance<P, R, E>(c: &mut PhoneController<'_, P, R>, env: &mut E, out: &mut Outcome, begin_us: u64, found: &mut Option<Found>) -> bool
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool,
    E: Env<P>,
{
    let now = c.backend().link().now_ns();
    c.backend().poll(now);
    let mut fatal = false;
    for notice in c.backend().notices() {
        match notice {
            Notice::Ready(info) if !out.ready => {
                out.ready = true;
                let ready_ms = (now / 1000).saturating_sub(begin_us) / 1000;
                out.ready_ms = Some(ready_ms);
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
                env.line(&format!("HCI ready {ready_ms} ms after the first UART byte"));
            }
            // A later start-up: power on or off.
            Notice::Ready(_) => {}
            // Boot reports from a paired keyboard or mouse: this owner pairs with nothing.
            Notice::Input(_) => {}
            Notice::Discovered { le, classic, reports, rssi, rssi_unavailable } => {
                *found = Some(Found { le, classic, reports, rssi, no_rssi: rssi_unavailable })
            }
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
    fatal | link_fatal(&c.backend().link().counts, env, out)
}

/// A refused packet or a link error: printed once, as the run ends.
fn link_fatal<P: Port, E: Env<P>>(counts: &LinkCounts, env: &mut E, out: &mut Outcome) -> bool {
    let mut fatal = false;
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
    fatal
}

/// A completed discovery's summary from its notice and its pages; the failure, if its counts are
/// not those of a passive LE scan that heard something. `classic_expected`: the owner's discovery
/// asked the air for BR/EDR devices (a user's Discover), so finding them is the point, not a fault;
/// the passive acceptance has no inquiry and must see none.
fn judge(summary: Summary, found: Found, classic_expected: bool, mut line: impl FnMut(&str)) -> Option<&'static str> {
    line(&summary.line());
    let classic = found.classic + summary.classic as usize;
    if found.le != summary.devices as usize {
        line(&format!("discovery notice differs: {} LE, {} BR/EDR devices", found.le, found.classic));
        Some("scan")
    } else if classic != 0 && !classic_expected {
        line(&format!("{classic} BR/EDR devices answered an inquiry nobody asked for"));
        Some("scan")
    } else if summary.reports == 0 && summary.devices == 0 {
        // With devices nearby, none heard is the radio or its clock (plan stage 6).
        Some("no advertising report")
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    PowerOn { deadline: u64 },
    Scan { since: u64, deadline: u64, generation: u64 },
    PowerOff { deadline: u64 },
}

/// Power on, one passive discovery, power off, through the service. `link` is the qca-bt link
/// after start-up; `begin_us` the port time of the first UART byte, for the HCI ready line.
pub fn run<P, R, E>(link: &mut Link<P>, random: R, env: &mut E, begin_us: u64) -> Outcome
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool,
    E: Env<P>,
{
    let mut c = Controller::new(Phone::new(PhoneLink::new(link, random)));
    let mut out = Outcome::default();
    let start = c.backend().link().now_ns();
    let mut phase = Phase::PowerOn { deadline: start + READY_MS * MS };
    let mut found = None;
    loop {
        // Host, link and receive-only failures end the run; the others still power off.
        if advance(&mut c, env, &mut out, begin_us, &mut found) {
            break;
        }
        let now = c.backend().link().now_ns();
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
                    let Some(f) = found else {
                        env.line("no discovery notice");
                        out.failed = Some("scan");
                        break;
                    };
                    let summary = Summary {
                        elapsed_ms: (now - since) / MS,
                        reports: f.reports,
                        rssi: f.rssi,
                        no_rssi: f.no_rssi,
                        ..summary
                    };
                    if let Some(step) = judge(summary, f, false, |t| env.line(t)) {
                        out.failed.get_or_insert(step);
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

/// Reads every page of `generation` and keeps only the number of devices.
fn summarise<B: Backend>(c: &mut Controller<B>, generation: u64, now: u64) -> Option<Summary> {
    let (mut devices, mut classic) = (0u32, 0u32);
    let mut cursor = 0;
    loop {
        let request = Request::Discover(DiscoverRequest { generation, cursor });
        let Ok(Reply::Discover(page)) = c.handle(Authority::Manage, request, now) else { return None };
        for d in &page.entries {
            if d.id.transport == Transport::Classic {
                classic += 1;
            } else {
                devices += 1;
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
        rssi: RssiHistogram::default(),
        no_rssi: 0,
        classic,
    })
}

/// btcheck stage 5: the owner serves `bluetooth/control` and a client drives it. The host starts
/// with the radio off (reset, idle, no random address). A client powers it on, which sets a fresh
/// random address, discovers and powers it off; the owner prints the discovery's counts as [`run`]
/// does. The session is done when power is off after a completed discovery and no client is
/// connected. At [`SESSION_MS`] after the first UART byte the owner ends it, powering off itself if
/// the radio is not off, and the run fails at "client".
///
/// [`Serve::step`] is one pass of the loop, so tests can run a client between passes; [`Serve::run`]
/// loops it with [`Env::idle`].
pub struct Serve<'a, P: Port, R: FnMut(&mut [u8]) -> bool>
where
    P::Error: core::fmt::Debug,
{
    c: PhoneController<'a, P, R>,
    out: Outcome,
    begin_us: u64,
    /// ns, port time.
    session_end: u64,
    found: Option<Found>,
    /// When the newest discovery was first seen running, and its counts once complete.
    scan_since: Option<u64>,
    /// Once the session ran out: the forced power-off's deadline, and whether the host took it.
    closing: Option<(u64, bool)>,
}

impl<'a, P, R> Serve<'a, P, R>
where
    P: Port,
    P::Error: core::fmt::Debug,
    R: FnMut(&mut [u8]) -> bool,
{
    pub fn new(link: &'a mut Link<P>, random: R, begin_us: u64) -> Self {
        Self::with_backend(Phone::new(PhoneLink::new(link, random)), begin_us)
    }
    fn with_backend(backend: Phone<PhoneLink<&'a mut Link<P>, R>>, begin_us: u64) -> Self {
        let mut c = Controller::new(backend);
        let now = c.backend().link().now_ns();
        // Before the first poll: the host's start-up ends with the radio off.
        let _ = c.backend().set_power(false, now);
        Self {
            c,
            out: Outcome::default(),
            begin_us,
            session_end: begin_us.saturating_mul(1000) + SESSION_MS * MS,
            found: None,
            scan_since: None,
            closing: None,
        }
    }
    /// The service as clients reach it.
    pub fn controller(&mut self) -> &mut PhoneController<'a, P, R> {
        &mut self.c
    }
    pub fn port(&mut self) -> &mut P {
        self.c.backend().link().port()
    }

    fn finish(&mut self) -> Option<Outcome> {
        let mut out = core::mem::take(&mut self.out);
        out.link = self.c.backend().link().counts.clone();
        out.denied = self.c.backend().denied;
        Some(out)
    }

    /// One pass: move packets, serve clients, follow the session. Some when the owner is done.
    pub fn step<E: Env<P>>(&mut self, env: &mut E) -> Option<Outcome> {
        if advance(&mut self.c, env, &mut self.out, self.begin_us, &mut self.found) {
            return self.finish();
        }
        let clients = env.serve(&mut self.c);
        // A request that broke the link is caught here, before the next poll.
        if link_fatal(&self.c.backend().link().counts, env, &mut self.out) {
            return self.finish();
        }
        let now = self.c.backend().link().now_ns();
        let status = self.c.status();
        match status.discovery {
            DiscoveryState::Running if self.scan_since.is_none() => self.scan_since = Some(now),
            DiscoveryState::Complete => {
                if let (Some(since), Some(f)) = (self.scan_since.take(), self.found.take()) {
                    let devices = self.c.backend().discovery().1;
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
                    if let Some(step) = judge(summary, f, false, |t| env.line(t)) {
                        self.out.failed.get_or_insert(step);
                    }
                    if !self.c.backend().link().counts.random_address_sent {
                        env.line("scanned without a random address");
                        self.out.failed.get_or_insert("random address");
                    }
                    self.out.summary = Some(summary);
                }
            }
            DiscoveryState::Failed if self.scan_since.take().is_some() => {
                env.line("discovery failed");
                self.out.failed.get_or_insert("scan");
            }
            _ => {}
        }
        if let Some((deadline, asked)) = self.closing {
            if status.power == Power::Off && asked {
                self.out.powered_off = true;
                env.line("power off: controller reset, idle");
                return self.finish();
            }
            if now > deadline {
                env.line(&format!("power off not done in {POWER_OFF_MS} ms"));
                self.out.failed.get_or_insert("power off");
                return self.finish();
            }
            if !asked {
                // The host refuses a reset while a procedure runs (a scan): ask again next pass.
                match self.c.handle(Authority::Manage, Request::SetPower(false), now) {
                    Ok(_) => self.closing = Some((deadline, true)),
                    Err(Error::WouldBlock) => {}
                    Err(e) => {
                        env.line(&format!("SetPower(false) refused {e:?}"));
                        self.out.failed.get_or_insert("power off");
                        return self.finish();
                    }
                }
            }
            return None;
        }
        if self.out.summary.is_some() && status.power == Power::Off && clients == 0 {
            self.out.powered_off = true;
            env.line("power off: controller reset, idle");
            if self.c.backend().denied > 0 {
                env.line(&format!("denied {} pair and connect requests", self.c.backend().denied));
            }
            return self.finish();
        }
        if now > self.session_end {
            env.line(&format!(
                "session not done {SESSION_MS} ms after the first UART byte: {}",
                if !self.out.ready {
                    "host not ready"
                } else if self.out.summary.is_none() {
                    "no discovery"
                } else if status.power != Power::Off {
                    "radio not powered off"
                } else {
                    "client still connected"
                }
            ));
            self.out.failed.get_or_insert("client");
            if status.power == Power::Off {
                self.out.powered_off = true;
                return self.finish();
            }
            self.closing = Some((now + POWER_OFF_MS * MS, false));
        }
        None
    }

    /// Steps until done, idling between passes.
    pub fn run<E: Env<P>>(mut self, env: &mut E) -> Outcome {
        loop {
            if let Some(out) = self.step(env) {
                return out;
            }
            env.idle(self.port());
        }
    }
}

/// The batch acceptance result (plan section 7, "Acceptance runs"): two lines, each short enough
/// for one row of the phone's console with btcheck's prefix, so a camera frame shows them whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accept<'s> {
    /// The run's first failure (btcheck's verdict), if any.
    pub failed: Option<&'s str>,
    pub ready_ms: Option<u64>,
    pub summary: Option<Summary>,
    /// UART_RECV counters at the end of the run: overrun and framing errors since attach.
    pub overrun: Option<u64>,
    pub framing: Option<u64>,
}

impl Accept<'_> {
    /// The step the run failed at: btcheck's verdict, else no HCI ready, no scan, the UART
    /// counters unread or an overrun.
    pub fn failure(&self) -> Option<&str> {
        self.failed.or(if self.ready_ms.is_none() {
            Some("ready")
        } else if self.summary.is_none() {
            Some("scan")
        } else {
            match (self.overrun, self.framing) {
                (Some(0), Some(_)) => None,
                (Some(_), Some(_)) => Some("overrun"),
                _ => Some("uart counters"),
            }
        })
    }
    pub fn passed(&self) -> bool {
        self.failure().is_none()
    }
    /// `BT-ACCEPT PASS ready=NNNNms reports=R devices=D` and `BT-ACCEPT rssi=A/B/C overrun=0
    /// framing=F` (RSSI per report: min/median to 5 dB/max, or `none`); or `BT-ACCEPT FAIL at STEP`.
    /// A run passes only with no failure, HCI ready, a summary and no overrun.
    pub fn lines(&self) -> Vec<String> {
        let (Some(ready), Some(s), Some(overrun), Some(framing), None) =
            (self.ready_ms, self.summary, self.overrun, self.framing, self.failure())
        else {
            return alloc::vec![format!("BT-ACCEPT FAIL at {}", self.failure().unwrap_or("uart counters"))];
        };
        let rssi = match (s.rssi.min, s.rssi.median(), s.rssi.max) {
            (Some(min), Some(median), Some(max)) => format!("{min}/{median}/{max}"),
            _ => String::from("none"),
        };
        alloc::vec![
            format!("BT-ACCEPT PASS ready={ready}ms reports={} devices={}", s.reports, s.devices),
            format!("BT-ACCEPT rssi={rssi} overrun={overrun} framing={framing}"),
        ]
    }
}

pub mod headset;
pub mod radio;

#[cfg(test)]
mod tests;
