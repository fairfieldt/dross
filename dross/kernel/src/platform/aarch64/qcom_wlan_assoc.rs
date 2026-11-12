// SPDX-License-Identifier: GPL-2.0-only
//! Association with one WPA2-PSK BSS after the scan, in the order mac80211
//! drives ath10k (Linux v6.12): ath10k_add_interface's vdev parameters, the
//! beacon interval (bss_info_changed), vdev start on the BSS channel, peer
//! create for the AP (sta_state NOTEXIST->NONE, confirmed by HTT peer map),
//! open-system authentication and the association request through WMI
//! management TX, with mac80211's 200 ms timeouts and 3 tries. A successful
//! association ends with a deauthentication: no key handshake yet.
//! The SSID comes from the build (DROSS_WIFI_SSID); nothing else does.
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use dross_abi::Error;
use wcn3990::{ieee80211 as f, wmi, wmi_scan as s, wmi_sta as t};

/// The network to join, read from the host's network list at build time.
pub(super) const TARGET_SSID: Option<&str> = option_env!("DROSS_WIFI_SSID");
const VDEV: u32 = 0;
/// mac80211 hw.conf.listen_interval = ath10k's max_listen_interval.
const LISTEN_INTERVAL: u16 = 5;
/// IEEE80211_AUTH_TIMEOUT / IEEE80211_ASSOC_TIMEOUT (HZ / 5) and tries.
const REPLY_NS: u64 = 200_000_000;
const TRIES: u32 = 3;
/// Bound on vdev start response and peer map, and on the leaving deauth.
const STEP_NS: u64 = 1_000_000_000;
const LEAVE_NS: u64 = 300_000_000;

/// The strongest BSS of the target network seen in the scan.
pub(super) struct Target {
    pub(super) channel: u32,
    pub(super) rssi: i32,
    pub(super) beacon: f::Beacon,
}
pub(super) enum Action {
    Wmi(&'static str, Vec<u8>),
    /// A management frame for WMI management TX with its descriptor ID (the
    /// caller supplies the DMA buffer).
    Mgmt(&'static str, u32, Vec<u8>),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    VdevStart,
    PeerMap,
    Auth,
    Assoc,
    Leave,
    Done,
}
pub(super) struct Assoc {
    mac: [u8; 6],
    bssid: [u8; 6],
    target: Target,
    state: State,
    since: u64,
    tries: u32,
    actions: VecDeque<Action>,
    aid: u16,
    outcome: Option<Result<u16, Error>>,
    mgmt_rx: u32,
    /// ath10k_wmi_mgmt_tx_alloc_msdu_id: IDs from 0.
    next_desc: u32,
    leave_desc: Option<u32>,
}
fn mac_text(m: [u8; 6]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}
fn freq(channel: u32) -> u16 {
    (if channel <= 14 { 2407 + 5 * channel } else { 5000 + 5 * channel }) as u16
}
fn ms(t: u64) -> u64 {
    t / 1_000_000
}
impl Assoc {
    pub(super) fn new(mac: [u8; 6], target: Target, now: u64) -> Result<Self, Error> {
        let bssid = target.beacon.bssid;
        let rsn = target.beacon.elements.rsn.as_deref().map(f::parse_rsn);
        let ok = matches!(rsn, Some(Ok(ref r)) if r.psk_ccmp());
        crate::println!(
            "wlan-assoc: target {} ch={} rssi={} bi={} cap={:#x} rsn-psk-ccmp={}",
            mac_text(bssid),
            target.channel,
            target.rssi,
            target.beacon.beacon_interval,
            target.beacon.capability,
            ok
        );
        if !ok {
            return Err(Error::NotSupported);
        }
        let ch = t::VdevChannel {
            freq: freq(target.channel),
            mode: if target.channel <= 14 { s::MODE_11G } else { s::MODE_11A },
            max_power: 40,
            max_reg_power: 40,
            antenna_gain: 0,
        };
        let bi = u32::from(target.beacon.beacon_interval);
        let mut actions = VecDeque::new();
        for (name, p, v) in [
            ("vdev param def_keyid", t::vdev_param::DEF_KEYID, 0),
            ("vdev param tx_encap", t::vdev_param::TX_ENCAP_TYPE, t::TXRX_NATIVE_WIFI),
            ("vdev param beacon_interval", t::vdev_param::BEACON_INTERVAL, bi),
        ] {
            actions.push_back(Action::Wmi(name, wmi::command(t::cmd::VDEV_SET_PARAM, &t::vdev_set_param(VDEV, p, v))));
        }
        actions.push_back(Action::Wmi("vdev start", wmi::command(t::cmd::VDEV_START_REQUEST, &t::vdev_start(VDEV, bi, 0, &ch))));
        Ok(Self { mac, bssid, target, state: State::VdevStart, since: now, tries: 0, actions, aid: 0, outcome: None, mgmt_rx: 0, next_desc: 0, leave_desc: None })
    }
    pub(super) fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }
    pub(super) fn outcome(&self) -> Option<Result<u16, Error>> {
        self.outcome
    }
    fn fail(&mut self, why: &str, e: Error) {
        crate::println!("wlan-assoc: failed {why} state={:?} mgmt-rx={}", self.state, self.mgmt_rx);
        self.state = State::Done;
        self.outcome = Some(Err(e));
    }
    fn mgmt(&mut self, name: &'static str, frame: Vec<u8>) -> u32 {
        let desc = self.next_desc;
        self.next_desc += 1;
        self.actions.push_back(Action::Mgmt(name, desc, frame));
        desc
    }
    fn send_auth(&mut self, now: u64) {
        self.state = State::Auth;
        self.tries += 1;
        self.since = now;
        self.mgmt("auth", f::auth_open(self.bssid, self.mac));
    }
    fn send_assoc(&mut self, now: u64) {
        match f::assoc_request_for(self.bssid, self.mac, &self.target.beacon, self.target.channel <= 14, LISTEN_INTERVAL) {
            Ok(frame) => {
                self.state = State::Assoc;
                self.tries += 1;
                self.since = now;
                self.mgmt("assoc req", frame);
            }
            Err(_) => self.fail("building the association request", Error::InvalidArgs),
        }
    }
    /// HTT peer map: ath10k_wait_for_peer_created.
    pub(super) fn peer_map(&mut self, p: t::PeerMap, now: u64) {
        crate::println!("wlan-assoc: peer map vdev={} id={} {} t={}ms", p.vdev, p.peer_id, mac_text(p.mac), ms(now));
        if self.state == State::PeerMap && p.mac == self.bssid {
            self.tries = 0;
            self.send_auth(now);
        }
    }
    /// A WMI event while associating; management RX is consumed here.
    pub(super) fn wmi_event(&mut self, id: u32, body: &[u8], now: u64) {
        match id {
            t::event::VDEV_START_RESP => match t::parse_vdev_start_resp(body) {
                Ok(r) => {
                    crate::println!("wlan-assoc: vdev start resp status={} type={} t={}ms", r.status, r.resp_type, ms(now));
                    if self.state == State::VdevStart {
                        if r.status != 0 {
                            return self.fail("vdev start", Error::NotSupported);
                        }
                        self.state = State::PeerMap;
                        self.since = now;
                        self.actions.push_back(Action::Wmi(
                            "peer create",
                            wmi::command(t::cmd::PEER_CREATE, &t::peer_create(VDEV, self.bssid, t::PEER_TYPE_DEFAULT)),
                        ));
                    }
                }
                Err(_) => self.fail("vdev start resp unreadable", Error::InvalidArgs),
            },
            t::event::MGMT_TX_COMPLETION => {
                if let Ok(c) = t::parse_mgmt_tx_compl(body) {
                    crate::println!("wlan-assoc: tx desc={} status={} ({}) t={}ms", c.desc_id, c.status, if c.status == 0 { "ack" } else { "no ack" }, ms(now));
                    if self.state == State::Leave && self.leave_desc == Some(c.desc_id) {
                        self.state = State::Done;
                        self.outcome = Some(Ok(self.aid));
                    }
                }
            }
            t::event::PEER_STA_KICKOUT => crate::println!("wlan-assoc: peer kickout t={}ms", ms(now)),
            s::event::MGMT_RX => {
                self.mgmt_rx += 1;
                let Ok(rx) = s::parse_mgmt_rx(body) else { return };
                if rx.dropped() {
                    return;
                }
                match f::parse_reply(rx.frame, self.mac, self.bssid) {
                    Ok(Some(reply)) => self.reply(reply, rx.rssi(), now),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    fn reply(&mut self, reply: f::Reply, rssi: i32, now: u64) {
        match (self.state, reply) {
            (State::Auth, f::Reply::Auth { algorithm, transaction, status }) => {
                crate::println!("wlan-assoc: auth resp alg={algorithm} seq={transaction} status={status} rssi={rssi} t={}ms", ms(now));
                if algorithm != 0 || transaction != 2 {
                    return;
                }
                if status != 0 {
                    return self.fail("authentication refused", Error::AccessDenied);
                }
                self.tries = 0;
                self.send_assoc(now);
            }
            (State::Assoc, f::Reply::Assoc { reassoc, capability, status, aid }) => {
                crate::println!(
                    "wlan-assoc: {}assoc resp status={status} aid={aid} cap={capability:#x} rssi={rssi} t={}ms",
                    if reassoc { "re" } else { "" },
                    ms(now)
                );
                if status != 0 {
                    return self.fail("association refused", Error::AccessDenied);
                }
                self.aid = aid;
                // No 4-way handshake in this stage: leave cleanly.
                self.state = State::Leave;
                self.since = now;
                let desc = self.mgmt("deauth", f::deauth(self.bssid, self.mac, f::REASON_DEAUTH_LEAVING));
                self.leave_desc = Some(desc);
            }
            (_, f::Reply::Deauth { reason }) | (_, f::Reply::Disassoc { reason }) => {
                crate::println!("wlan-assoc: {:?} from the AP reason={reason} t={}ms", reply, ms(now));
                if matches!(self.state, State::Auth | State::Assoc) {
                    self.fail("dropped by the AP", Error::AccessDenied);
                }
            }
            _ => {}
        }
    }
    /// Timeouts and retries (ieee80211_sta_work's auth/assoc timers).
    pub(super) fn poll(&mut self, now: u64) {
        let waited = now.saturating_sub(self.since);
        match self.state {
            State::VdevStart if waited > STEP_NS => self.fail("no vdev start response", Error::TimedOut),
            State::PeerMap if waited > STEP_NS => self.fail("no peer map", Error::TimedOut),
            State::Auth | State::Assoc if waited > REPLY_NS => {
                if self.tries >= TRIES {
                    let what = if self.state == State::Auth { "no authentication response" } else { "no association response" };
                    self.fail(what, Error::TimedOut);
                } else if self.state == State::Auth {
                    self.send_auth(now);
                } else {
                    self.send_assoc(now);
                }
            }
            State::Leave if waited > LEAVE_NS => {
                self.state = State::Done;
                self.outcome = Some(Ok(self.aid));
            }
            _ => {}
        }
    }
}
