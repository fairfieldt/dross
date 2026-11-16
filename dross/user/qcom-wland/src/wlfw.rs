//! WLFW (QMI service 0x45) from the Wi-Fi service: the WLAN firmware's start-up to mission mode, which the kernel ran
//! inside its modem session before (WLFW_DISCOVER). The modem service (modemd) owns the QRTR router and serves its
//! clients an endpoint (`qcom_ipc::client`): this opens a port to WLFW on it and runs `wcn3990::handshake` over
//! that port, in ath10k's order. The few steps only the kernel or the owner can take come out as `Step`s: the
//! TrustZone assignment of each MSA subregion and the rails (the WLAN `SecureFirmware` resource), and the board data
//! (the image's bdwlan bundle).
//!
//! The endpoint hides QRTR addresses from its clients; the handshake speaks QRTR packets, so the client wraps each
//! datagram in a packet between two fixed addresses and unwraps what the handshake sends.
use alloc::vec::Vec;
use qcom_ipc::client::{self, Reason, Reply, Request};
use wcn3990::{
    handshake::{Action, Handshake},
    qrtr::{Address, Packet, Server, WLFW_SERVICE},
    wlfw::{MsaRange, MsaRegion},
};

/// The addresses the handshake sees: ours and the service's. Only the endpoint's port numbers are real.
const LOCAL: Address = Address { node: 1, port: wcn3990::handshake::CLIENT_PORT };
const REMOTE_NODE: u32 = 0;
/// WLAN's MSA reservation, which MSA_INFO offers (the kernel's assignment checks every region against it).
const MSA_BASE: u64 = 0x8df0_0000;
const MSA_BYTES: u32 = 0x10_0000;
/// From the service's appearance to mission mode. ath10k waits longer per request; the whole start-up takes a few
/// seconds, most of it board data.
const START_NS: u64 = 30_000_000_000;
/// Between tries while the modem hasn't announced WLFW yet, or after a start-up that failed.
const RETRY_NS: u64 = 1_000_000_000;
const TAG: u32 = 0x45;

/// What the start-up needs from the service around it.
pub trait Platform {
    /// TrustZone assignment of one MSA subregion (SECURE_FIRMWARE WLAN_ASSIGN). False if refused.
    fn assign(&mut self, region: MsaRegion) -> bool;
    /// WLAN's rails and reference clock (SECURE_FIRMWARE WLAN_POWER). False if refused or not yet possible.
    fn power(&mut self) -> bool;
    /// The exact board data for a WLFW board ID, if the image has it.
    fn board(&mut self, id: u32) -> Option<Vec<u8>>;
}

enum State {
    /// Waiting for the endpoint's HELLO, or to ask (again) after `at`.
    Closed { at: u64 },
    Opening,
    Running { port: u32, handshake: Handshake },
    Ready,
    Failed,
}

/// The WLFW client: feed it the endpoint's messages, take what it sends, and poll it.
pub struct Wlfw {
    state: State,
    generation: Option<u64>,
    out: Vec<Vec<u8>>,
    pub log: Vec<alloc::string::String>,
    failures: u32,
}

impl Default for Wlfw {
    fn default() -> Self {
        Self { state: State::Closed { at: 0 }, generation: None, out: Vec::new(), log: Vec::new(), failures: 0 }
    }
}

impl Wlfw {
    /// WLAN is in mission mode: the copy engines may start.
    pub fn ready(&self) -> bool {
        matches!(self.state, State::Ready)
    }
    /// The start-up failed in a way another try won't fix this boot.
    pub fn failed(&self) -> bool {
        matches!(self.state, State::Failed)
    }
    /// The next message for the endpoint's channel.
    pub fn take(&mut self) -> Option<Vec<u8>> {
        if self.out.is_empty() { None } else { Some(self.out.remove(0)) }
    }
    fn send(&mut self, request: Request<'_>) {
        match request.encode() {
            Ok(bytes) => self.out.push(bytes),
            Err(e) => self.log.push(alloc::format!("wlfw: a request the endpoint can't take ({e:?})")),
        }
    }
    fn retry(&mut self, why: &str, now: u64) {
        self.failures += 1;
        self.log.push(alloc::format!("wlfw: {why}; again in a second"));
        // A handshake that failed several times won't pass by trying more: the firmware or our side is wrong.
        self.state = if self.failures >= 5 { State::Failed } else { State::Closed { at: now + RETRY_NS } };
    }

    /// A message from the modem service's endpoint.
    pub fn message(&mut self, bytes: &[u8], now: u64) {
        let Ok(reply) = Reply::parse(bytes) else { return };
        match reply {
            Reply::Hello { generation } => {
                // The first HELLO this run sees says nothing new; a later, different one is a new modem service run.
                let fresh = self.generation.replace(generation).is_some_and(|old| old != generation);
                // A new run of the modem service (modemd's handoff, `modemd 2`): it closed every client port, so
                // a start-up in progress opens WLFW again on the new run. Once WLAN is in mission mode WLFW isn't
                // needed again (ath10k only listens for its indications), so a ready service stays ready. One that
                // gave up gets its tries back: what failed may have been the old run.
                if fresh && !matches!(self.state, State::Ready) {
                    if matches!(self.state, State::Failed) {
                        self.failures = 0;
                        self.log.push("wlfw: a new modem service run; trying again".into());
                    }
                    self.state = State::Closed { at: now };
                }
            }
            Reply::Opened { tag: TAG, port, version } if matches!(self.state, State::Opening) => {
                let server = Server { service: WLFW_SERVICE, instance: version, address: Address { node: REMOTE_NODE, port } };
                let started = MsaRange::new(MSA_BASE, MSA_BYTES).and_then(|grant| Handshake::new(LOCAL, server, grant, now, now + START_NS));
                match started {
                    Ok(handshake) => {
                        self.log.push(alloc::format!("wlfw: service open (version {version})"));
                        self.state = State::Running { port, handshake };
                    }
                    Err(e) => {
                        self.send(Request::Close { port });
                        self.retry(&alloc::format!("not a WLFW service this client speaks ({e:?})"), now);
                    }
                }
            }
            Reply::Refused { tag: TAG, reason } if matches!(self.state, State::Opening) => {
                // Not announced yet: the modem is still starting. Anything else is worth saying.
                if reason != Reason::NotAnnounced {
                    self.log.push(alloc::format!("wlfw: open refused {reason:?}"));
                }
                self.state = State::Closed { at: now + RETRY_NS };
            }
            Reply::Datagram { port, body } => {
                if let State::Running { port: ours, handshake } = &mut self.state
                    && *ours == port
                {
                    let packet = Packet { kind: 1, source: Address { node: REMOTE_NODE, port }, destination: LOCAL, confirm_rx: false, body };
                    if let Ok(bytes) = packet.encode() {
                        handshake.receive(&bytes, now);
                    }
                }
            }
            Reply::Lost { port } | Reply::Failed { port, .. } => {
                if matches!(&self.state, State::Running { port: ours, .. } if *ours == port) {
                    self.retry("the service went away during start-up", now);
                }
            }
            _ => {}
        }
    }

    /// Runs the start-up as far as it can go now.
    pub fn poll(&mut self, platform: &mut dyn Platform, now: u64) {
        // No need to wait for the endpoint's HELLO: a restarted Wi-Fi service on the same channel gets none (the modem
        // service said it once, to the run before), and an OPEN before it waits in the channel.
        if let State::Closed { at } = self.state
            && now >= at
        {
            self.send(Request::Open { tag: TAG, service: WLFW_SERVICE });
            self.state = State::Opening;
        }
        for _ in 0..64 {
            let State::Running { port, handshake } = &mut self.state else { return };
            let port = *port;
            match handshake.next(now) {
                Ok(Action::Wait) => return,
                Ok(Action::Send(bytes)) => {
                    let Ok(packet) = Packet::parse(&bytes) else { return self.retry("an unreadable request", now) };
                    let body = packet.body.to_vec();
                    self.send(Request::Send { port, body: &body });
                }
                Ok(Action::Assign(region)) => {
                    if !platform.assign(region) {
                        return self.retry("an MSA region wasn't assigned", now);
                    }
                    let State::Running { handshake, .. } = &mut self.state else { return };
                    if handshake.assigned(region).is_err() {
                        return self.retry("the MSA assignment came out of turn", now);
                    }
                }
                Ok(Action::Board(id)) => {
                    let Some(data) = platform.board(id) else {
                        self.log.push(alloc::format!("wlfw: no board data for board ID {id:#x}"));
                        self.state = State::Failed;
                        return;
                    };
                    if handshake.board(data).is_err() {
                        return self.retry("board data refused", now);
                    }
                }
                Ok(Action::PowerUp) => {
                    if !platform.power() {
                        return self.retry("WLAN rails refused", now);
                    }
                    let State::Running { handshake, .. } = &mut self.state else { return };
                    if handshake.powered(now).is_err() {
                        return self.retry("rails came out of turn", now);
                    }
                }
                Ok(Action::Ready) => {
                    let o = handshake.observed();
                    self.log.push(alloc::format!(
                        "wlfw: mission mode in {} ms (board data {} segments)",
                        now.saturating_sub(o.started) / 1_000_000,
                        o.board_segments
                    ));
                    self.send(Request::Close { port });
                    self.state = State::Ready;
                    return;
                }
                Err(e) => {
                    let stage = handshake.observed().failure.map(|(s, _)| s);
                    self.send(Request::Close { port });
                    return self.retry(&alloc::format!("start-up failed at {stage:?} ({e:?})"), now);
                }
            }
        }
    }
}

/// The endpoint's message kinds, re-exported for the owner's channel loop.
pub use client::MESSAGE_MAX;

#[cfg(test)]
mod tests {
    use super::*;
    use qcom_ipc::qmi::{Builder, Kind, Message};
    use wcn3990::wlfw;

    #[derive(Default)]
    struct Kernel {
        powered: u32,
        assigned: Vec<MsaRegion>,
    }
    impl Platform for Kernel {
        fn assign(&mut self, region: MsaRegion) -> bool {
            self.assigned.push(region);
            true
        }
        fn power(&mut self) -> bool {
            self.powered += 1;
            true
        }
        fn board(&mut self, _: u32) -> Option<Vec<u8>> {
            None
        }
    }
    fn reply(r: Reply<'_>) -> Vec<u8> {
        r.encode().unwrap()
    }
    /// The QMI request in the next SEND on `port`: (transaction, message id).
    fn request(w: &mut Wlfw, port: u32) -> (u16, u16) {
        let bytes = w.take().expect("a request");
        let Ok(Request::Send { port: p, body }) = Request::parse(&bytes) else { panic!("not a SEND") };
        assert_eq!(p, port);
        let m = Message::parse(body).unwrap();
        assert_eq!(m.kind, Kind::Request);
        (m.transaction, m.id)
    }
    fn response(port: u32, txn: u16, id: u16, fields: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut b = Builder::new(Kind::Response, txn, id);
        b.field(2, &[0, 0, 0, 0]).unwrap();
        for (tag, value) in fields {
            b.field(*tag, value).unwrap();
        }
        reply(Reply::Datagram { port, body: &b.finish() })
    }

    #[test]
    fn opens_wlfw_at_once_and_waits_while_it_isnt_announced() {
        let (mut w, mut k) = (Wlfw::default(), Kernel::default());
        w.poll(&mut k, 0);
        assert_eq!(Request::parse(&w.take().unwrap()).unwrap(), Request::Open { tag: TAG, service: 0x45 });
        w.message(&reply(Reply::Hello { generation: 7 }), 0);
        w.poll(&mut k, 0);
        assert!(w.take().is_none(), "the first HELLO while opening asks nothing again");
        w.message(&reply(Reply::Refused { tag: TAG, reason: Reason::NotAnnounced }), 1);
        w.poll(&mut k, 2);
        assert!(w.take().is_none(), "asks again only after a second");
        w.poll(&mut k, 2 + RETRY_NS);
        assert!(matches!(Request::parse(&w.take().unwrap()), Ok(Request::Open { .. })));
    }

    #[test]
    fn a_ready_firmware_goes_straight_to_rails_configuration_and_mission_mode() {
        let (mut w, mut k) = (Wlfw::default(), Kernel::default());
        w.message(&reply(Reply::Hello { generation: 1 }), 0);
        w.poll(&mut k, 0);
        w.take();
        w.message(&reply(Reply::Opened { tag: TAG, port: 9, version: 1 }), 0);
        w.poll(&mut k, 0);
        let (t, id) = request(&mut w, 9);
        assert_eq!(id, wlfw::IND_REGISTER);
        // As after a crash of an earlier run: the firmware reports itself ready.
        w.message(&response(9, t, id, &[(0x10, wlfw::FW_STATUS_READY.to_le_bytes().to_vec())]), 1);
        w.poll(&mut k, 1);
        assert_eq!(k.powered, 1, "the rails, through the kernel");
        let (t, id) = request(&mut w, 9);
        assert_eq!(id, wlfw::WLAN_CONFIG);
        w.message(&response(9, t, id, &[]), 2);
        w.poll(&mut k, 2);
        let (t, id) = request(&mut w, 9);
        assert_eq!(id, wlfw::WLAN_MODE);
        w.message(&response(9, t, id, &[]), 3);
        w.poll(&mut k, 3);
        assert!(w.ready());
        assert_eq!(Request::parse(&w.take().unwrap()).unwrap(), Request::Close { port: 9 });
        // A new run of the modem service changes nothing once WLAN is in mission mode.
        w.message(&reply(Reply::Hello { generation: 2 }), 4);
        w.poll(&mut k, 4);
        assert!(w.ready() && w.take().is_none());
    }

    #[test]
    fn a_lost_service_or_a_new_modem_service_run_starts_over_until_it_gives_up() {
        let (mut w, mut k) = (Wlfw::default(), Kernel::default());
        w.message(&reply(Reply::Hello { generation: 1 }), 0);
        let mut now = 0;
        for _ in 0..5 {
            w.poll(&mut k, now);
            assert!(matches!(Request::parse(&w.take().unwrap()), Ok(Request::Open { .. })));
            w.message(&reply(Reply::Opened { tag: TAG, port: 4, version: 1 }), now);
            w.poll(&mut k, now);
            request(&mut w, 4);
            w.message(&reply(Reply::Lost { port: 4 }), now);
            now += RETRY_NS;
        }
        assert!(w.failed(), "five starts that failed are enough");
        let mut w = Wlfw::default();
        w.message(&reply(Reply::Hello { generation: 1 }), 0);
        w.poll(&mut k, 0);
        w.take();
        w.message(&reply(Reply::Opened { tag: TAG, port: 4, version: 1 }), 0);
        w.message(&reply(Reply::Hello { generation: 2 }), 1);
        w.poll(&mut k, 1);
        assert!(matches!(Request::parse(&w.take().unwrap()), Ok(Request::Open { .. })), "the old port is gone");
    }

    #[test]
    fn after_a_modem_service_restart_the_next_wlfw_request_goes_to_the_new_port() {
        let (mut w, mut k) = (Wlfw::default(), Kernel::default());
        w.message(&reply(Reply::Hello { generation: 1 }), 0);
        w.poll(&mut k, 0);
        w.take();
        w.message(&reply(Reply::Opened { tag: TAG, port: 4, version: 1 }), 0);
        w.poll(&mut k, 0);
        let (old_txn, id) = request(&mut w, 4);
        assert_eq!(id, wlfw::IND_REGISTER);
        // modemd hands over to a new run: its HELLO, then the old port's late answer, which must change nothing.
        w.message(&reply(Reply::Hello { generation: 2 }), 1);
        w.message(&response(4, old_txn, id, &[(0x10, wlfw::FW_STATUS_READY.to_le_bytes().to_vec())]), 1);
        w.poll(&mut k, 1);
        assert_eq!(Request::parse(&w.take().unwrap()).unwrap(), Request::Open { tag: TAG, service: 0x45 });
        assert_eq!(k.powered, 0, "nothing acted on the old port's answer");
        w.message(&reply(Reply::Opened { tag: TAG, port: 11, version: 1 }), 2);
        w.poll(&mut k, 2);
        let (t, id) = request(&mut w, 11);
        assert_eq!(id, wlfw::IND_REGISTER, "the start-up begins again on the new run's port");
        w.message(&response(11, t, id, &[(0x10, wlfw::FW_STATUS_READY.to_le_bytes().to_vec())]), 3);
        w.poll(&mut k, 3);
        assert_eq!(k.powered, 1);
        let (_, id) = request(&mut w, 11);
        assert_eq!(id, wlfw::WLAN_CONFIG);
    }

    #[test]
    fn a_client_that_gave_up_tries_again_on_a_new_modem_service_run() {
        let (mut w, mut k) = (Wlfw::default(), Kernel::default());
        w.message(&reply(Reply::Hello { generation: 1 }), 0);
        let mut now = 0;
        for _ in 0..5 {
            w.poll(&mut k, now);
            w.take();
            w.message(&reply(Reply::Opened { tag: TAG, port: 4, version: 1 }), now);
            w.poll(&mut k, now);
            request(&mut w, 4);
            w.message(&reply(Reply::Lost { port: 4 }), now);
            now += RETRY_NS;
        }
        assert!(w.failed());
        w.poll(&mut k, now);
        assert!(w.take().is_none(), "a client that gave up asks nothing");
        w.message(&reply(Reply::Hello { generation: 2 }), now);
        w.poll(&mut k, now);
        assert!(!w.failed());
        assert!(matches!(Request::parse(&w.take().unwrap()), Ok(Request::Open { .. })));
    }
}
