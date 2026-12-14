//! The classic (BR/EDR) link to one device, and the two servers a hands-free unit needs on it.
//!
//! The steps: page the one device this link is for and refuse every other (`Create_Connection`,
//! `Reject_Connection_Request` with "unacceptable address"); prove the link's key from the bond the
//! caller supplies (`Link_Key_Request_Reply`, then `Authentication_Requested`); run the L2CAP
//! signalling the peer asks for and open the two service channels a headset uses — SDP on PSM 1,
//! where [`crate::sdp`] answers with the Audio Gateway record, and RFCOMM on PSM 3, where
//! [`crate::rfcomm`] carries the AT channel. Nothing is paired here: a peer whose key this link was
//! not given cannot get in, which is what makes the admission both authenticated and explicit.
//!
//! Sans-I/O. The caller hands in HCI events and ACL payloads, and takes out HCI packets and the
//! events the stack above cares about (the RFCOMM channel opening, its bytes, its end).
//!
//! References: Bluetooth Core Specification Vol 4 Part E §7.1.5, §7.1.8, §7.1.9, §7.1.11, §7.1.12,
//! §7.7.3, §7.7.6, §7.7.23; Vol 3 Part A §4 (L2CAP signalling: §4.2-§4.8); field layouts from
//! Linux's `include/net/bluetooth/hci.h` and `l2cap.h`.

use alloc::vec::Vec;

use crate::addr::Address;
use crate::hci::{self, Boundary, Command, PACKET_TYPE_ACL};
use crate::rfcomm::{self, Assembler, End, Mux};
use crate::sdp;
use crate::Error;

/// L2CAP's service discovery PSM (Vol 3 Part A §4; Linux `L2CAP_PSM_SDP`).
pub const PSM_SDP: u16 = 0x0001;
/// L2CAP's RFCOMM PSM (Linux `L2CAP_PSM_RFCOMM`).
pub const PSM_RFCOMM: u16 = 0x0003;

/// `Link_Type` 0x01: an ACL link (Vol 4 Part E §7.7.3).
pub const LINK_TYPE_ACL: u8 = 0x01;

/// The signaling channel's identifier (Linux `L2CAP_CID_SIGNALING`).
const CID_SIGNALING: u16 = 0x0001;
/// Where dynamic channel identifiers start (Linux `L2CAP_CID_DYN_START`).
const CID_DYNAMIC_START: u16 = 0x0040;
const MAX_CHANNELS: usize = 4;
/// The largest L2CAP payload this end accepts, and the one it announces.
pub const DEFAULT_L2CAP_MTU: u16 = 672;

/// L2CAP signaling commands (Vol 3 Part A §4; Linux `L2CAP_CONN_REQ` and its neighbours).
mod signal {
    pub const COMMAND_REJECT: u8 = 0x01;
    pub const CONNECTION_REQUEST: u8 = 0x02;
    pub const CONNECTION_RESPONSE: u8 = 0x03;
    pub const CONFIGURE_REQUEST: u8 = 0x04;
    pub const CONFIGURE_RESPONSE: u8 = 0x05;
    pub const DISCONNECTION_REQUEST: u8 = 0x06;
    pub const DISCONNECTION_RESPONSE: u8 = 0x07;
    pub const ECHO_REQUEST: u8 = 0x08;
    pub const ECHO_RESPONSE: u8 = 0x09;
    pub const INFORMATION_REQUEST: u8 = 0x0A;
    pub const INFORMATION_RESPONSE: u8 = 0x0B;

    pub const SUCCESS: u16 = 0x0000;
    pub const BAD_PSM: u16 = 0x0002;
    pub const NO_RESOURCES: u16 = 0x0004;
    /// The "not supported" result of an information request.
    pub const NOT_SUPPORTED: u16 = 0x0001;
    pub const INFO_CONNECTIONLESS_MTU: u16 = 0x0001;
    /// Configure options (Linux `L2CAP_CONF_*`).
    pub const OPTION_MTU: u8 = 0x01;
    #[allow(dead_code)]
    pub const OPTION_RFC: u8 = 0x04;
}

/// How this link may get in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    /// A stored link key: the link is proved with it, and no pairing is possible.
    Bond([u8; 16]),
    /// No key yet, and the user asked for this peer to be paired: an unproved link runs secure
    /// simple pairing, and the key the controller makes comes back as [`Event::Bond`] to be stored.
    /// A peer that needs a passkey or a comparison instead reaches [`Event::Confirm`] and waits for
    /// [`Link::confirm`]; nothing is ever confirmed on the user's behalf.
    Pair,
}

/// What the link needs to know before it starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// The one device this link is for: the user's own headset, named in the phone's configuration.
    pub peer: Address,
    /// A stored key, or permission to pair this peer (see [`Admission`]).
    pub admission: Admission,
    /// The RFCOMM server channel the Audio Gateway record advertises.
    pub rfcomm_channel: u8,
    /// The Audio Gateway's features, as the SDP record's `SupportedFeatures` carries them.
    pub ag_features: u16,
    /// The RFCOMM frame size this side accepts.
    pub rfcomm_mtu: u16,
    /// The largest ACL payload the controller takes in one packet (`Read_Buffer_Size`).
    pub acl_payload: u16,
    /// From the page to Connection Complete.
    pub page_timeout_ms: u32,
    /// From Connection Complete to Authentication Complete.
    pub auth_timeout_ms: u32,
    /// From authentication to the headset's AT channel opening.
    pub setup_timeout_ms: u32,
    /// From a confirmation request to the user's answer. Nothing is assumed while it waits.
    pub confirmation_timeout_ms: u32,
}

impl Config {
    /// A link to `peer`, with the Audio Gateway's features and the usual bounds.
    pub fn new(peer: Address, admission: Admission, ag_features: u16) -> Self {
        Config {
            peer,
            admission,
            rfcomm_channel: 1,
            ag_features,
            rfcomm_mtu: rfcomm::DEFAULT_MTU,
            acl_payload: 256,
            page_timeout_ms: 10_000,
            auth_timeout_ms: 5_000,
            setup_timeout_ms: 10_000,
            confirmation_timeout_ms: 30_000,
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        let bounds = [self.page_timeout_ms, self.auth_timeout_ms, self.setup_timeout_ms, self.confirmation_timeout_ms];
        if bounds.iter().any(|ms| *ms == 0 || *ms > 120_000)
            || !(1..=30).contains(&self.rfcomm_channel)
            || self.rfcomm_mtu == 0
            || self.rfcomm_mtu > rfcomm::MAX_MTU
            || self.acl_payload < 27
        {
            return Err(Error::InvalidParameter);
        }
        Ok(())
    }
}

/// How the link's authentication was earned. A stored key proves only that the controller took the
/// key this side gave it; a pairing proves the peer took part in one the user asked for. Anything
/// else is no proof at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Proof {
    None,
    /// The controller asked for this peer's key and was given the stored one.
    StoredKey,
    /// Secure simple pairing completed and the controller made the key, in this session.
    Paired,
}

/// Where the link is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Before [`Link::start`].
    Idle,
    /// A page is out.
    Paging,
    /// The ACL link is up; its key is being proved.
    Authenticating,
    /// Authenticated: the peer may open its SDP and RFCOMM channels.
    Up,
    /// The link failed or ended. Nothing more is sent.
    Down,
}

/// Why the link did not come up, or went away.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    /// Connection Complete carried this error code.
    Connection(u8),
    /// Authentication Complete carried this error code: the key is not the peer's, or it refused.
    Authentication(u8),
    /// The peer asked for a key this link was not given: it is not bonded here.
    NotBonded,
    /// Secure simple pairing failed with this status (Simple_Pairing_Complete).
    Pairing(u8),
    /// The link was declared authenticated without a key this side supplied and without a pairing it
    /// asked for: nothing here can say whose key proved it, so the link is dropped.
    Unproved,
    /// The peer asked for a kind of pairing this side cannot do — a passkey to be typed, an
    /// out-of-band exchange — so the pairing is refused rather than approximated.
    UnsupportedPairing,
    /// A step took longer than its bound.
    Timeout(&'static str),
    /// The link went down, or the peer disconnected.
    PeerGone,
    /// A packet did not match its layout.
    Malformed,
}

/// What the stack above is told.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// The link is authenticated; the peer's channels may follow.
    Ready,
    /// The AT channel opened: AT commands may be sent.
    Opened,
    /// Bytes the headset sent on the AT channel.
    Data(Vec<u8>),
    /// The AT channel ended.
    Ended(End),
    /// The peer needs the user's confirmation of this passkey before the link can be bonded. Neither
    /// answer is sent until [`Link::confirm`] is called; the pair times out otherwise.
    Confirm { passkey: u32 },
    /// The controller made a link key for this peer during pairing: store it, and it is what a later
    /// run proves the link with.
    Bond { key: [u8; 16], key_type: u8 },
    /// The link is down and nothing more will be sent.
    Down(Failure),
}

/// What the caller sends: one HCI packet, or something the stack above needs to know.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// A whole HCI packet, transport type byte first (Vol 4 Part A §2).
    Packet(Vec<u8>),
    Event(Event),
}

/// One dynamic L2CAP channel.
#[derive(Clone, Copy, Debug)]
struct Channel {
    psm: u16,
    local: u16,
    remote: u16,
    /// True when this side initiated the L2CAP Connection Request (active AG client).
    client: bool,
    /// The largest payload the peer accepts from this side.
    peer_mtu: u16,
    our_configuration_sent: bool,
    our_configuration_ok: bool,
    peer_configuration: bool,
    open: bool,
}

/// The classic link.
pub struct Link {
    config: Config,
    sdp: sdp::Server,
    state: State,
    acl_handle: Option<u16>,
    deadline: Option<u64>,
    channels: Vec<Channel>,
    next_cid: u16,
    next_sig_id: u8,
    remote_hfp_channel: u8,
    hfp_client_started: bool,
    rfcomm: Option<Mux>,
    rfcomm_assembler: Assembler,
    /// Whether this link may carry voice: the caller's audio path, and no other, turns it on. With
    /// it off, `setup_synchronous` refuses, so a control-only run cannot open a headset's
    /// microphone even by mistake.
    audio: bool,
    /// The key this link proves itself with, once it has one.
    admission: Admission,
    /// How the link was proved: a stored key this side supplied, or a pairing that completed.
    proof: Proof,
    /// Secure simple pairing completed with success for this peer (Simple_Pairing_Complete 0).
    paired: bool,
    /// Authentication completed for this link's handle.
    authenticated: bool,
    /// The new key has been handed out, once.
    bond_sent: bool,
    /// The key the controller made, waiting for the pairing's own completion before it means
    /// anything (the two events arrive in either order).
    pending_key: Option<([u8; 16], u8)>,
    /// When a confirmation the user has not answered becomes a refusal.
    confirmation: Option<u64>,
    /// The ACL fragments of one L2CAP frame being put back together.
    acl_buffer: Vec<u8>,
    acl_boundary: Option<Boundary>,
    out: Vec<Action>,
}

impl Link {
    pub fn new(config: Config) -> Result<Self, Error> {
        config.validate()?;
        Ok(Link {
            sdp: sdp::Server::hands_free(config.rfcomm_channel, config.ag_features),
            admission: config.admission,
            audio: false,
            proof: Proof::None,
            paired: false,
            authenticated: false,
            bond_sent: false,
            pending_key: None,
            confirmation: None,
            config,
            state: State::Idle,
            acl_handle: None,
            deadline: None,
            channels: Vec::new(),
            next_cid: CID_DYNAMIC_START,
            next_sig_id: 1,
            remote_hfp_channel: 1,
            hfp_client_started: false,
            rfcomm: None,
            rfcomm_assembler: Assembler::new(),
            acl_buffer: Vec::new(),
            acl_boundary: None,
            out: Vec::new(),
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn next_deadline(&self) -> Option<u64> {
        // A confirmation the user owes is the next step, ahead of the authentication bound it holds
        // open.
        self.confirmation.or(self.deadline)
    }

    /// The one device this link is for.
    pub fn peer(&self) -> Address {
        self.config.peer
    }

    pub fn take(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.out)
    }

    /// Actively initiate HFP Audio Gateway client discovery (`SDP` for UUID `0x111E`, then
    /// `RFCOMM` to the headset's discovered HFP channel) when the headset does not open HFP on
    /// its own after link encryption (e.g. Apple AirPods Pro 3).
    pub fn initiate_hfp(&mut self) -> bool {
        if self.state != State::Up || self.hfp_client_started || self.rfcomm.is_some() {
            return false;
        }
        if self.channels.iter().any(|c| c.psm == PSM_RFCOMM) {
            return false;
        }
        self.hfp_client_started = true;
        self.open_client_channel(PSM_SDP);
        true
    }

    fn alloc_sig_id(&mut self) -> u8 {
        let id = self.next_sig_id.max(1);
        self.next_sig_id = id.wrapping_add(1).max(1);
        id
    }

    fn open_client_channel(&mut self, psm: u16) {
        if self.channels.len() >= MAX_CHANNELS {
            return;
        }
        let local = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(1).max(CID_DYNAMIC_START);
        self.channels.push(Channel {
            psm,
            local,
            remote: 0,
            client: true,
            peer_mtu: DEFAULT_L2CAP_MTU,
            our_configuration_sent: false,
            our_configuration_ok: false,
            peer_configuration: false,
            open: false,
        });
        let mut req = Vec::with_capacity(4);
        req.extend_from_slice(&psm.to_le_bytes());
        req.extend_from_slice(&local.to_le_bytes());
        let id = self.alloc_sig_id();
        self.signal(signal::CONNECTION_REQUEST, id, &req);
    }

    /// Starts the page. Only this device is paged, and only this one will be accepted.
    pub fn start(&mut self, now_ms: u64) -> Result<(), Error> {
        if self.state != State::Idle {
            return Err(Error::InvalidState);
        }
        self.state = State::Paging;
        self.deadline = Some(now_ms + self.config.page_timeout_ms as u64);
        // A pairing the user asked for needs the controller's secure simple pairing on. It changes
        // nothing for a link that has a key: the key is answered before any pairing starts.
        if self.admission == Admission::Pair {
            self.send_command(Command::WriteSimplePairingMode(true));
        }
        self.send_command(Command::CreateConnection {
            peer: self.config.peer,
            packet_type: PACKET_TYPE_ACL,
            page_scan_repetition: 0x01,
            clock_offset: 0,
            role_switch: false,
        });
        Ok(())
    }

    /// The link is authenticated: hand out the bond if the pairing earned one, then say Ready. A
    /// bond waits for the authentication on this link's own handle, the pairing's success, the key
    /// the controller made, and the user's answer to any confirmation still owed to them.
    fn set_up(&mut self, now_ms: u64) {
        if !self.authenticated || self.confirmation.is_some() {
            return;
        }
        if self.admission == Admission::Pair
            && self.paired
            && self.proof == Proof::Paired
            && !self.bond_sent
            && let Some((key, key_type)) = self.pending_key.take()
        {
            self.admission = Admission::Bond(key);
            self.paired = false;
            self.bond_sent = true;
            self.out.push(Action::Event(Event::Bond { key, key_type }));
        }
        self.state = State::Up;
        self.deadline = Some(now_ms + self.config.setup_timeout_ms as u64);
        if !self.out.iter().any(|a| matches!(a, Action::Event(Event::Ready))) {
            self.out.push(Action::Event(Event::Ready));
        }
    }

    /// The user's answer to a confirmation request. Nothing else can answer it.
    pub fn confirm(&mut self, accept: bool) -> Result<(), Error> {
        if self.confirmation.take().is_none() {
            return Err(Error::InvalidState);
        }
        let peer = self.config.peer;
        if accept {
            self.send_command(Command::UserConfirmationRequestReply { peer });
            // With the user's answer in, a bond that was waiting for it can go out.
            if self.authenticated {
                self.set_up(0);
            }
        } else {
            // The user refused: the key this pairing made is not a bond, and the link falls when the
            // controller reports the pairing failed.
            self.pending_key = None;
            self.send_command(Command::UserConfirmationRequestNegativeReply { peer });
        }
        Ok(())
    }

    /// Whether the peer is waiting for the user's confirmation.
    pub fn awaiting_confirmation(&self) -> bool {
        self.confirmation.is_some()
    }

    /// The key this link is proving itself with, once it has one.
    pub fn admission(&self) -> Admission {
        self.admission
    }

    /// Ends the link at this side's request.
    pub fn shutdown(&mut self) {
        if let Some(handle) = self.acl_handle
            && self.state != State::Down
        {
            self.send_command(Command::Disconnect { handle, reason: 0x13 });
        }
        if let Some(mux) = self.rfcomm.as_mut() {
            mux.shutdown();
        }
        self.drain_rfcomm();
        self.fail(Failure::PeerGone, false);
    }

    /// One HCI event, without its transport byte or header.
    pub fn hci(&mut self, event: &hci::Event<'_>, now_ms: u64) {
        match *event {
            hci::Event::ConnectionComplete { status, handle, peer, link_type } => {
                if peer != self.config.peer {
                    // Not the device this link exists for: refuse it and let the caller see that
                    // something answered that should not have.
                    if status == 0 {
                        self.send_command(Command::Disconnect { handle, reason: 0x05 });
                    }
                    self.fail(Failure::Connection(status), true);
                    return;
                }
                if status != 0 {
                    self.fail(Failure::Connection(status), true);
                    return;
                }
                if link_type != LINK_TYPE_ACL {
                    self.send_command(Command::Disconnect { handle, reason: 0x05 });
                    self.fail(Failure::Malformed, true);
                    return;
                }
                self.acl_handle = Some(handle);
                self.state = State::Authenticating;
                self.deadline = Some(now_ms + self.config.auth_timeout_ms as u64);
                self.send_command(Command::AuthenticationRequested { handle });
            }
            hci::Event::ConnectionRequest { peer, link_type } => {
                // One link, one device, one type: ACL, for the selected peer, while a page to it is
                // outstanding. A synchronous request is refused here and now — this path never
                // carries voice, and accepting one would open a headset's microphone — and so is a
                // request in any other phase, where a second link would be nobody's.
                if peer != self.config.peer {
                    // §7.1.9: 0x0B, unacceptable BD_ADDR. The refusal never names the device.
                    self.send_command(Command::RejectConnectionRequest { peer, reason: 0x0B });
                } else if link_type != LINK_TYPE_ACL || self.state != State::Paging {
                    self.send_command(Command::RejectConnectionRequest { peer, reason: 0x0D });
                } else {
                    // The selected device got there first: accept, and become master so the timing
                    // of the AT channel is ours.
                    self.send_command(Command::AcceptConnectionRequest { peer, role: 0x00 });
                }
            }
            hci::Event::LinkKeyRequest { peer } => {
                match (peer == self.config.peer, self.admission) {
                    (true, Admission::Bond(key)) => {
                        self.proof = Proof::StoredKey;
                        self.send_command(Command::LinkKeyRequestReply { peer, key })
                    }
                    // No key for this peer. Refusing it is what lets secure simple pairing run when
                    // the user asked for this pairing, and what ends the link when they did not.
                    _ => self.send_command(Command::LinkKeyRequestNegativeReply { peer }),
                }
            }
            hci::Event::UserPasskeyRequest { peer } => {
                // A peer that wants a passkey typed in is not supported here: this side has no
                // keyboard, and the pairing the user asked for is Just Works. Refused, and the
                // pairing then fails closed on the controller's side.
                self.send_command(Command::UserPasskeyRequestNegativeReply { peer });
                if peer == self.config.peer {
                    self.fail(Failure::UnsupportedPairing, true);
                }
            }
            hci::Event::IoCapabilityRequest { peer } => {
                if peer != self.config.peer || self.admission != Admission::Pair {
                    // Pairing was not asked for with this device: refuse to take part, with this
                    // event's own refusal (0x05: pairing not allowed).
                    self.send_command(Command::IoCapabilityRequestNegativeReply { peer, reason: 0x05 });
                    return;
                }
                self.send_command(Command::IoCapabilityRequestReply {
                    peer,
                    capability: hci::IO_CAPABILITY_NO_INPUT_NO_OUTPUT,
                    oob_data: hci::OOB_DATA_NONE,
                    authentication: hci::AUTHENTICATION_GENERAL_BONDING,
                });
            }
            hci::Event::UserConfirmationRequest { peer, passkey } => {
                if peer != self.config.peer || self.admission != Admission::Pair {
                    self.send_command(Command::UserConfirmationRequestNegativeReply { peer });
                    return;
                }
                // The user decides, out of band. Until they do, nothing is answered.
                if self.confirmation.is_some() {
                    self.send_command(Command::UserConfirmationRequestNegativeReply { peer });
                    return;
                }
                self.confirmation = Some(now_ms + self.config.confirmation_timeout_ms as u64);
                self.out.push(Action::Event(Event::Confirm { passkey }));
            }
            hci::Event::LinkKeyNotification { peer, key, key_type } => {
                // A key means a bond only when the peer is the selected one, the user asked for this
                // pairing, and secure simple pairing completes for it. Until both events are here it
                // is kept aside, never stored; a key that arrives without the other half is dropped
                // with the link.
                if peer != self.config.peer || self.admission != Admission::Pair {
                    self.fail(Failure::Unproved, true);
                    return;
                }
                self.pending_key = Some((key, key_type));
                // The bond is handed out once this link is authenticated; the key alone is not a
                // bond, and a new one on an already-bonded link is not either.
                if self.authenticated {
                    self.set_up(0);
                }
            }
            hci::Event::SimplePairingComplete { status, peer } => {
                if peer != self.config.peer {
                    return;
                }
                if status != 0 {
                    // A failed pairing stores nothing, not even a key the controller announced,
                    // and tears down the ACL link so subsequent reconnects don't hit 0x0B.
                    self.pending_key = None;
                    if let Some(handle) = self.acl_handle {
                        self.send_command(Command::Disconnect { handle, reason: 0x13 });
                    }
                    self.fail(Failure::Pairing(status), true);
                    return;
                }
                self.paired = self.admission == Admission::Pair;
                if self.authenticated {
                    self.set_up(0);
                }
            }
            hci::Event::AuthenticationComplete { status, handle } => {
                if Some(handle) != self.acl_handle {
                    return;
                }
                if status != 0 {
                    // The key is not this peer's, or it refused: drop the link rather than keep an
                    // unproved one (0x05, authentication failure).
                    self.pending_key = None;
                    self.send_command(Command::Disconnect { handle, reason: 0x05 });
                    self.fail(Failure::Authentication(status), true);
                    return;
                }
                if self.proof == Proof::None && self.paired && self.admission == Admission::Pair {
                    // The pairing this side took part in is what proved the link.
                    self.proof = Proof::Paired;
                }
                if self.proof == Proof::None {
                    // Authenticated, but not with anything this side gave or took part in: a cached
                    // key, or a controller state nobody can vouch for. Dropped, not trusted.
                    self.pending_key = None;
                    self.send_command(Command::Disconnect { handle, reason: 0x05 });
                    self.fail(Failure::Unproved, true);
                    return;
                }
                self.authenticated = true;
                self.set_up(now_ms);
            }
            hci::Event::DisconnectionComplete { handle, .. } => {
                if Some(handle) == self.acl_handle {
                    if let Some(mux) = self.rfcomm.as_mut() {
                        mux.shutdown();
                    }
                    self.drain_rfcomm();
                    self.fail(Failure::PeerGone, true);
                }
            }
            _ => {}
        }
    }

    /// One ACL payload from the controller, with its boundary flag.
    /// One ACL payload for `handle`. Nothing is parsed before the link is authenticated: the SDP and
    /// RFCOMM servers exist only behind a proved link, and a frame for any other handle is nobody's.
    pub fn acl(&mut self, handle: u16, boundary: Boundary, data: &[u8], _now_ms: u64) -> Result<(), Error> {
        if self.state != State::Up || self.acl_handle != Some(handle) {
            return Err(Error::InvalidState);
        }
        match boundary {
            Boundary::FirstNonFlushable | Boundary::FirstFlushable => {
                self.acl_buffer.clear();
                self.acl_boundary = Some(boundary);
            }
            Boundary::Continuing if self.acl_boundary.is_none() => return Err(Error::Malformed),
            Boundary::Continuing => {}
        }
        self.acl_buffer.extend_from_slice(data);
        if self.acl_buffer.len() > 4 + DEFAULT_L2CAP_MTU as usize {
            self.acl_buffer.clear();
            self.acl_boundary = None;
            return Err(Error::Malformed);
        }
        let Some(total) = self.l2cap_total() else { return Ok(()) };
        if self.acl_buffer.len() < total {
            return Ok(());
        }
        let frame: Vec<u8> = self.acl_buffer.drain(..total).collect();
        self.acl_buffer.clear();
        self.acl_boundary = None;
        self.l2cap_frame(&frame)
    }

    fn l2cap_total(&self) -> Option<usize> {
        if self.acl_buffer.len() < 4 {
            return None;
        }
        Some(4 + u16::from_le_bytes([self.acl_buffer[0], self.acl_buffer[1]]) as usize)
    }

    /// Asks the controller for the eSCO link the gateway negotiated (E §7.1.26), on this link's
    /// ACL handle. False when there is no link to hang it on.
    pub fn setup_synchronous(&mut self, params: crate::sco::Params) -> bool {
        // No voice on a link that is not authenticated, and none unless the caller brought an audio
        // path. The request is refused, never made and cancelled later.
        if self.state != State::Up || !self.audio {
            return false;
        }
        let Some(handle) = self.acl_handle else { return false };
        match params.setup_packet(handle) {
            Ok(packet) => {
                self.out.push(Action::Packet(packet));
                true
            }
            Err(_) => false,
        }
    }

    /// Asks the controller for the eSCO link using `Enhanced_Setup_Synchronous_Connection`
    /// (E §7.1.45, opcode `0x043D`) with explicit HCI data paths (`Input/Output_Data_Path = 0x00`)
    /// so controllers such as WCN3990 deliver SCO audio packets over HCI UART instead of PCM.
    pub fn setup_synchronous_enhanced_hci(&mut self, params: crate::sco::Params) -> bool {
        if self.state != State::Up || !self.audio {
            return false;
        }
        let Some(handle) = self.acl_handle else { return false };
        match params.enhanced_setup_hci_packet(handle) {
            Ok(packet) => {
                self.out.push(Action::Packet(packet));
                true
            }
            Err(_) => false,
        }
    }

    /// Releases a synchronous connection, or any other, at this side's request (§7.1.6).
    pub fn disconnect(&mut self, handle: u16, reason: u8) {
        self.send_command(Command::Disconnect { handle, reason });
    }

    /// Lets this link carry voice. Only the audio path turns it on; the control path never does.
    pub fn allow_audio(&mut self, on: bool) {
        self.audio = on;
    }

    /// Whether this link may carry voice.
    pub fn audio_allowed(&self) -> bool {
        self.audio
    }

    /// The ACL link's handle, once connected.
    pub fn acl_handle(&self) -> Option<u16> {
        self.acl_handle
    }

    /// Sends bytes on the AT channel, as a headset's peer would. Bytes the peer's credits do not
    /// allow yet stay queued for [`Link::flush`].
    pub fn send(&mut self, bytes: &[u8]) -> usize {
        let Some(mux) = self.rfcomm.as_mut() else { return 0 };
        let mut taken = 0;
        while taken < bytes.len() {
            let n = mux.send(&bytes[taken..]);
            if n == 0 {
                break;
            }
            taken += n;
        }
        self.drain_rfcomm();
        taken
    }

    /// Retries whatever the peer's credits held back.
    pub fn flush(&mut self) {
        if let Some(mux) = self.rfcomm.as_mut() {
            mux.flush();
        }
        self.drain_rfcomm();
    }

    /// Runs the deadlines.
    pub fn tick(&mut self, now_ms: u64) {
        if let Some(deadline) = self.confirmation
            && now_ms >= deadline
        {
            self.confirmation = None;
            self.pending_key = None;
            let peer = self.config.peer;
            self.send_command(Command::UserConfirmationRequestNegativeReply { peer });
            self.fail(Failure::Timeout("confirmation"), true);
            return;
        }
        let Some(deadline) = self.deadline else { return };
        if now_ms < deadline {
            return;
        }
        match self.state {
            State::Paging => self.fail(Failure::Timeout("page"), true),
            // A comparison the user has not answered yet holds the authentication open: its own
            // bound, not this one, decides when waiting becomes a refusal.
            State::Authenticating if self.confirmation.is_some() => {}
            State::Authenticating => self.fail(Failure::Timeout("authentication"), true),
            State::Up if !self.rfcomm.as_ref().is_some_and(|m| m.open()) => {
                self.fail(Failure::Timeout("AT channel"), true)
            }
            _ => self.deadline = None,
        }
    }

    /// One L2CAP frame: header then payload.
    fn l2cap_frame(&mut self, frame: &[u8]) -> Result<(), Error> {
        if frame.len() < 4 {
            return Err(Error::Malformed);
        }
        let length = u16::from_le_bytes([frame[0], frame[1]]) as usize;
        if frame.len() != 4 + length {
            return Err(Error::Malformed);
        }
        let cid = u16::from_le_bytes([frame[2], frame[3]]);
        let payload = &frame[4..];
        if cid == CID_SIGNALING {
            return self.signalling(payload);
        }
        let Some(index) = self.channels.iter().position(|c| c.local == cid && c.open) else {
            // A frame for a channel that is not open: refuse it by a command reject, which is
            // what L2CAP says a receiver does with an unknown channel.
            self.command_reject(0x0000, cid);
            return Ok(());
        };
        let remote = self.channels[index].remote;
        let psm = self.channels[index].psm;
        let is_client = self.channels[index].client;
        match psm {
            PSM_SDP => {
                if is_client {
                    if let Some(ch) = sdp::parse_rfcomm_channel_from_sdp_rsp(payload) {
                        self.remote_hfp_channel = ch;
                    }
                    // Close our client SDP channel and open RFCOMM to the headset's HFP channel.
                    let local = self.channels[index].local;
                    let mut disc = Vec::with_capacity(4);
                    disc.extend_from_slice(&remote.to_le_bytes());
                    disc.extend_from_slice(&local.to_le_bytes());
                    let id = self.alloc_sig_id();
                    self.signal(signal::DISCONNECTION_REQUEST, id, &disc);
                    self.channels.remove(index);
                    if !self.channels.iter().any(|c| c.psm == PSM_RFCOMM) {
                        self.open_client_channel(PSM_RFCOMM);
                    }
                } else if let Some(response) = self.sdp.handle(payload) {
                    self.l2cap_send(remote, &response);
                }
            }
            PSM_RFCOMM => {
                let frames = self.rfcomm_assembler.push(payload)?;
                let Some(mux) = self.rfcomm.as_mut() else { return Ok(()) };
                for frame in frames {
                    mux.frame(frame)?;
                }
                self.drain_rfcomm();
            }
            _ => {}
        }
        Ok(())
    }

    /// L2CAP signalling: code, identifier, length, data.
    fn signalling(&mut self, payload: &[u8]) -> Result<(), Error> {
        if payload.len() < 4 {
            return Err(Error::Malformed);
        }
        let (&code, rest) = payload.split_first().ok_or(Error::Malformed)?;
        let (&identifier, rest) = rest.split_first().ok_or(Error::Malformed)?;
        let length = u16::from_le_bytes([rest[0], rest[1]]) as usize;
        let data = &rest[2..];
        if data.len() < length {
            return Err(Error::Malformed);
        }
        let data = &data[..length];
        match code {
            signal::CONNECTION_REQUEST => {
                if data.len() != 4 {
                    return Err(Error::Malformed);
                }
                let psm = u16::from_le_bytes([data[0], data[1]]);
                let scid = u16::from_le_bytes([data[2], data[3]]);
                let supported = psm == PSM_SDP || psm == PSM_RFCOMM;
                let room = self.channels.len() < MAX_CHANNELS && self.channels.iter().all(|c| c.remote != scid);
                if !supported || !room {
                    let result = if supported { signal::NO_RESOURCES } else { signal::BAD_PSM };
                    let mut response = Vec::with_capacity(8);
                    // Core Spec Vol 3 Part A §4.3: Destination CID (0), Source CID (peer's scid).
                    response.extend_from_slice(&0u16.to_le_bytes());
                    response.extend_from_slice(&scid.to_le_bytes());
                    response.extend_from_slice(&result.to_le_bytes());
                    response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                    self.signal(signal::CONNECTION_RESPONSE, identifier, &response);
                    return Ok(());
                }
                let local = self.next_cid;
                self.next_cid = self.next_cid.wrapping_add(1).max(CID_DYNAMIC_START);
                let mut channel = Channel {
                    psm,
                    local,
                    remote: scid,
                    client: false,
                    peer_mtu: DEFAULT_L2CAP_MTU,
                    our_configuration_sent: false,
                    our_configuration_ok: false,
                    peer_configuration: false,
                    open: false,
                };
                // Core Spec Vol 3 Part A §4.3: Destination CID (our local), Source CID (peer's scid).
                let mut response = Vec::with_capacity(8);
                response.extend_from_slice(&local.to_le_bytes());
                response.extend_from_slice(&scid.to_le_bytes());
                response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                self.signal(signal::CONNECTION_RESPONSE, identifier, &response);
                let mut options = Vec::new();
                options.push(signal::OPTION_MTU);
                options.push(2);
                options.extend_from_slice(&DEFAULT_L2CAP_MTU.to_le_bytes());
                let mut request = Vec::with_capacity(4 + options.len());
                request.extend_from_slice(&scid.to_le_bytes());
                request.extend_from_slice(&0u16.to_le_bytes());
                request.extend_from_slice(&options);
                self.signal(signal::CONFIGURE_REQUEST, identifier, &request);
                channel.our_configuration_sent = true;
                self.channels.push(channel);
            }
            signal::CONFIGURE_REQUEST => {
                if data.len() < 4 {
                    return Err(Error::Malformed);
                }
                let dcid = u16::from_le_bytes([data[0], data[1]]);
                let Some(index) = self.channels.iter().position(|c| c.local == dcid) else {
                    // Nothing listens on that channel: answer that it does not exist.
                    let mut response = Vec::with_capacity(6);
                    response.extend_from_slice(&dcid.to_le_bytes());
                    response.extend_from_slice(&0u16.to_le_bytes());
                    response.extend_from_slice(&2u16.to_le_bytes()); // rejected
                    self.signal(signal::CONFIGURE_RESPONSE, identifier, &response);
                    return Ok(());
                };
                // The peer's options: the MTU it accepts from this side, and an RFC it wants.
                let mut at = 4;
                while at + 2 <= data.len() {
                    let kind = data[at] & 0x7F;
                    let len = data[at + 1] as usize;
                    if at + 2 + len > data.len() {
                        return Err(Error::Malformed);
                    }
                    let value = &data[at + 2..at + 2 + len];
                    if kind == signal::OPTION_MTU && len == 2 {
                        self.channels[index].peer_mtu = u16::from_le_bytes([value[0], value[1]]);
                    }
                    at += 2 + len;
                }
                self.channels[index].peer_configuration = true;
                let remote = self.channels[index].remote;
                // Core Spec Vol 3 Part A §4.5: Source CID is the sender's (peer's) endpoint CID.
                let mut response = Vec::with_capacity(6);
                response.extend_from_slice(&remote.to_le_bytes());
                response.extend_from_slice(&0u16.to_le_bytes());
                response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                self.signal(signal::CONFIGURE_RESPONSE, identifier, &response);
                self.maybe_open(index);
            }
            signal::CONFIGURE_RESPONSE => {
                if data.len() < 6 {
                    return Err(Error::Malformed);
                }
                let scid = u16::from_le_bytes([data[0], data[1]]);
                let result = u16::from_le_bytes([data[4], data[5]]);
                let Some(index) = self.channels.iter().position(|c| c.local == scid) else {
                    return Ok(());
                };
                if result != signal::SUCCESS {
                    // This side's configuration was refused: the channel does not open, and a
                    // refusal is reported rather than worked around.
                    self.close_channel(index, End::Refused);
                    return Ok(());
                }
                self.channels[index].our_configuration_ok = true;
                self.maybe_open(index);
            }
            signal::DISCONNECTION_REQUEST => {
                if data.len() != 4 {
                    return Err(Error::Malformed);
                }
                let dcid = u16::from_le_bytes([data[0], data[1]]);
                let scid = u16::from_le_bytes([data[2], data[3]]);
                let mut response = Vec::with_capacity(4);
                response.extend_from_slice(&dcid.to_le_bytes());
                response.extend_from_slice(&scid.to_le_bytes());
                self.signal(signal::DISCONNECTION_RESPONSE, identifier, &response);
                if let Some(index) = self.channels.iter().position(|c| c.local == dcid) {
                    self.close_channel(index, End::Disconnected);
                }
            }
            signal::ECHO_REQUEST => {
                self.signal(signal::ECHO_RESPONSE, identifier, data);
            }
            signal::INFORMATION_REQUEST => {
                if data.len() != 2 {
                    return Err(Error::Malformed);
                }
                let kind = u16::from_le_bytes([data[0], data[1]]);
                let mut response = Vec::with_capacity(12);
                response.extend_from_slice(&kind.to_le_bytes());
                match kind {
                    signal::INFO_CONNECTIONLESS_MTU => {
                        response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                        response.extend_from_slice(&DEFAULT_L2CAP_MTU.to_le_bytes());
                    }
                    0x0002 => {
                        // Extended Features Supported (Vol 3 Part A §4.12): Fixed Channels (bit 7).
                        response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                        response.extend_from_slice(&0x0000_0080u32.to_le_bytes());
                    }
                    0x0003 => {
                        // Fixed Channels Supported (Vol 3 Part A §4.12): L2CAP Signaling (0x0001).
                        response.extend_from_slice(&signal::SUCCESS.to_le_bytes());
                        response.extend_from_slice(&[0x02, 0, 0, 0, 0, 0, 0, 0]);
                    }
                    _ => {
                        response.extend_from_slice(&signal::NOT_SUPPORTED.to_le_bytes());
                    }
                }
                self.signal(signal::INFORMATION_RESPONSE, identifier, &response);
            }
            signal::CONNECTION_RESPONSE => {
                if data.len() != 8 {
                    return Err(Error::Malformed);
                }
                let dcid = u16::from_le_bytes([data[0], data[1]]);
                let scid = u16::from_le_bytes([data[2], data[3]]);
                let result = u16::from_le_bytes([data[4], data[5]]);
                let Some(index) = self.channels.iter().position(|c| c.client && c.local == scid) else {
                    return Ok(());
                };
                if result == 0x0001 {
                    // Connection Pending (Core Spec Vol 3 Part A §4.3): wait for final response.
                    if dcid != 0 {
                        self.channels[index].remote = dcid;
                    }
                    return Ok(());
                }
                if result != signal::SUCCESS {
                    let psm = self.channels[index].psm;
                    self.channels.remove(index);
                    if psm == PSM_SDP && !self.channels.iter().any(|c| c.psm == PSM_RFCOMM) {
                        // SDP refused: still attempt RFCOMM directly on default HFP channel 1.
                        self.open_client_channel(PSM_RFCOMM);
                    }
                    return Ok(());
                }
                self.channels[index].remote = dcid;
                if !self.channels[index].our_configuration_sent {
                    self.channels[index].our_configuration_sent = true;
                    let mut options = Vec::new();
                    options.push(signal::OPTION_MTU);
                    options.push(2);
                    options.extend_from_slice(&DEFAULT_L2CAP_MTU.to_le_bytes());
                    let mut req = Vec::with_capacity(4 + options.len());
                    req.extend_from_slice(&dcid.to_le_bytes());
                    req.extend_from_slice(&0u16.to_le_bytes());
                    req.extend_from_slice(&options);
                    let id = self.alloc_sig_id();
                    self.signal(signal::CONFIGURE_REQUEST, id, &req);
                }
            }
            signal::COMMAND_REJECT | signal::DISCONNECTION_RESPONSE
            | signal::ECHO_RESPONSE | signal::INFORMATION_RESPONSE => {}
            _ => {
                // §4.1: an unknown command is answered with "command not understood" (0x0000) and
                // the code and identifier it carried.
                let mut data = Vec::with_capacity(4);
                data.extend_from_slice(&0u16.to_le_bytes());
                data.push(code);
                data.push(identifier);
                self.signal(signal::COMMAND_REJECT, 0, &data);
            }
        }
        Ok(())
    }

    /// Opens a channel whose two configurations are agreed.
    fn maybe_open(&mut self, index: usize) {
        let channel = &mut self.channels[index];
        if channel.open || !channel.our_configuration_ok || !channel.peer_configuration {
            return;
        }
        channel.open = true;
        let psm = channel.psm;
        let is_client = channel.client;
        let remote = channel.remote;
        if is_client && psm == PSM_SDP {
            let sdp_req = sdp::encode_service_search_attr_req(0x0001, sdp::uuid::HANDS_FREE);
            self.l2cap_send(remote, &sdp_req);
            return;
        }
        if psm == PSM_RFCOMM && self.rfcomm.is_none() {
            let mux_res = if is_client {
                Mux::new_client(self.remote_hfp_channel, self.config.rfcomm_mtu)
            } else {
                Mux::new(self.config.rfcomm_channel, self.config.rfcomm_mtu)
            };
            match mux_res {
                Ok(mux) => {
                    self.rfcomm = Some(mux);
                    if is_client {
                        self.drain_rfcomm();
                    }
                }
                Err(_) => {
                    let local = self.channels[index].local;
                    self.channels.remove(index);
                    self.command_reject(0x0000, local);
                }
            }
        }
    }

    /// Ends one L2CAP channel here, reporting it if it was the AT channel.
    fn close_channel(&mut self, index: usize, why: End) {
        let channel = self.channels.remove(index);
        if channel.psm == PSM_RFCOMM {
            self.rfcomm = None;
            self.rfcomm_assembler.clear();
            self.out.push(Action::Event(Event::Ended(why)));
        }
    }

    /// Sends one L2CAP frame on `cid`, split into ACL packets.
    fn l2cap_send(&mut self, cid: u16, payload: &[u8]) {
        let Some(handle) = self.acl_handle else { return };
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        frame.extend_from_slice(&cid.to_le_bytes());
        frame.extend_from_slice(payload);
        let step = (self.config.acl_payload as usize).max(1);
        for (i, chunk) in frame.chunks(step).enumerate() {
            // Core Spec Vol 4 Part E §5.4.2: BR/EDR ACL uses FirstFlushable (PB=0b10).
            let boundary = if i == 0 { Boundary::FirstFlushable } else { Boundary::Continuing };
            let packet = hci::encode_acl(handle, boundary, chunk);
            let mut framed = Vec::with_capacity(1 + packet.len());
            framed.push(hci::PacketType::Acl as u8);
            framed.extend_from_slice(&packet);
            self.out.push(Action::Packet(framed));
        }
    }

    fn signal(&mut self, code: u8, identifier: u8, data: &[u8]) {
        let mut payload = Vec::with_capacity(4 + data.len());
        payload.push(code);
        payload.push(identifier);
        payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
        payload.extend_from_slice(data);
        self.l2cap_send(CID_SIGNALING, &payload);
    }

    fn command_reject(&mut self, reason: u16, cid: u16) {
        let mut data = Vec::with_capacity(4);
        data.extend_from_slice(&reason.to_le_bytes());
        data.extend_from_slice(&cid.to_le_bytes());
        self.signal(signal::COMMAND_REJECT, 0, &data);
    }

    fn send_command(&mut self, command: Command) {
        let packet = command.encode();
        let mut framed = Vec::with_capacity(1 + packet.len());
        framed.push(hci::PacketType::Command as u8);
        framed.extend_from_slice(&packet);
        self.out.push(Action::Packet(framed));
    }

    /// Moves what the RFCOMM multiplexer wants onto the L2CAP channel and to the caller.
    fn drain_rfcomm(&mut self) {
        let Some(mut mux) = self.rfcomm.take() else { return };
        let mut keep = true;
        for action in mux.take() {
            match action {
                rfcomm::Action::Send(frame) => {
                    if let Some(channel) = self.channels.iter().find(|c| c.psm == PSM_RFCOMM && c.open) {
                        let cid = channel.remote;
                        self.l2cap_send(cid, &frame);
                    }
                }
                rfcomm::Action::Opened => self.out.push(Action::Event(Event::Opened)),
                rfcomm::Action::Data(data) => self.out.push(Action::Event(Event::Data(data))),
                rfcomm::Action::Ended(why) => {
                    self.out.push(Action::Event(Event::Ended(why)));
                    keep = false;
                }
            }
        }
        if keep {
            // The AT channel is open: its own deadlines (the caller's session bound) take over.
            if mux.open() {
                self.deadline = None;
            }
            self.rfcomm = Some(mux);
        }
    }

    fn fail(&mut self, failure: Failure, report: bool) {
        if self.state == State::Down {
            return;
        }
        self.state = State::Down;
        self.deadline = None;
        self.acl_handle = None;
        self.confirmation = None;
        self.pending_key = None;
        self.bond_sent = false;
        self.channels.clear();
        self.rfcomm = None;
        self.rfcomm_assembler.clear();
        if report {
            self.out.push(Action::Event(Event::Down(failure)));
        }
    }
}

/// The link's own reading of an HCI ACL packet, for a caller that has the whole packet.
pub fn acl_boundary(packet: &[u8]) -> Result<(Boundary, &[u8]), Error> {
    let (header, data) = hci::parse_acl(packet)?;
    Ok((header.boundary, data))
}

/// Whether an event is one this link handles.
pub fn handles(event: &hci::Event<'_>) -> bool {
    matches!(
        event,
        hci::Event::ConnectionComplete { .. }
            | hci::Event::ConnectionRequest { .. }
            | hci::Event::LinkKeyRequest { .. }
            | hci::Event::LinkKeyNotification { .. }
            | hci::Event::IoCapabilityRequest { .. }
            | hci::Event::UserConfirmationRequest { .. }
            | hci::Event::UserPasskeyRequest { .. }
            | hci::Event::SimplePairingComplete { .. }
            | hci::Event::AuthenticationComplete { .. }
            | hci::Event::DisconnectionComplete { .. }
    )
}
