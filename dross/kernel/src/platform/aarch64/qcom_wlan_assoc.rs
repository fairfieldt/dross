// SPDX-License-Identifier: GPL-2.0-only
//! Association with one WPA2-PSK BSS after the scan, in the order mac80211
//! and wpa_supplicant drive ath10k (Linux v6.12):
//! - ath10k_add_interface's vdev parameters and the beacon interval;
//! - vdev start on the BSS channel; peer create for the AP (HTT peer map);
//! - open-system authentication and the association request through WMI
//!   management TX, with mac80211's 200 ms timeouts and 3 tries;
//! - with a network key module: ath10k_bss_assoc (peer assoc, vdev up), the
//!   EAPOL 4-way handshake over HTT data TX/RX (wpa_supplicant's wpa.c:
//!   SNonce, PTK, message 2, message 3 MIC/replay/ANonce/RSN checks and GTK
//!   unwrap, message 4), then ath10k_set_key for the pairwise and group keys
//!   and ath10k_station_authorize;
//! - then DHCP, ARP for the gateway and one ICMP echo (qcom_wlan_net.rs).
//! Without a key module a successful association ends with a deauthentication.
//! No key material is printed.
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use dross_abi::Error;
use super::net::Net;
use wcn3990::{eapol, htt_rx, htt_tx, ieee80211 as f, wifi_key::NetworkKey, wmi, wmi_scan as s, wmi_sta as t, wpa};

/// The network to join when no key module names one (stage 1 builds).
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
/// Waits for EAPOL messages 1 and 3 from the AP (its own retry period is ~1 s).
const EAPOL_NS: u64 = 3_000_000_000;
/// Each install-key completion (ath10k_install_key waits 3 s).
const KEY_NS: u64 = 3_000_000_000;

/// The strongest BSS of the target network seen in the scan.
pub(super) struct Target {
    pub(super) channel: u32,
    pub(super) rssi: i32,
    pub(super) beacon: f::Beacon,
}
pub(super) enum Action {
    Wmi(&'static str, Vec<u8>),
    /// A management frame for WMI management TX with its descriptor ID.
    Mgmt(&'static str, u32, Vec<u8>),
    /// A native-wifi data frame for HTT TX with its MSDU ID; Protected
    /// frames are encrypted by the firmware (htt_tx::no_encrypt).
    Data(&'static str, u16, Vec<u8>),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    VdevStart,
    PeerMap,
    Auth,
    Assoc,
    Msg1,
    Msg3,
    KeyPairwise,
    KeyGroup,
    Authorize,
    Net,
    Leave,
    Done,
}
struct FourWay {
    ptk: wpa::Ptk,
    anonce: [u8; 32],
    snonce: [u8; 32],
    replay: [u8; 8],
    version: u8,
    gtk: Option<eapol::Gtk>,
    msg4: Option<u16>,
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
    next_msdu: u16,
    key: Option<NetworkKey>,
    way: Option<FourWay>,
    eapol_rx: u32,
    authorized: bool,
    net: Option<Net>,
    pinged: bool,
    failed_step: &'static str,
    rx: RxStats,
}
/// Why received data MSDUs did or did not reach the handshake or the network stage.
#[derive(Default)]
struct RxStats {
    msdus: u32,
    decap: [u32; 4],
    offload: u32,
    not_data: u32,
    short: u32,
    no_llc: u32,
    fcs: u32,
    decrypt: u32,
    mic: u32,
    length: u32,
    mcast: u32,
    wrong_bssid: u32,
    not_from_ds: u32,
    wrong_da: u32,
    eapol: u32,
    ipv4: u32,
    arp: u32,
    other_type: u32,
    own_sa: u32,
    dumped: u32,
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
    pub(super) fn new(mac: [u8; 6], target: Target, key: Option<NetworkKey>, now: u64) -> Result<Self, Error> {
        let bssid = target.beacon.bssid;
        let rsn = target.beacon.elements.rsn.as_deref().map(f::parse_rsn);
        let ok = matches!(rsn, Some(Ok(ref r)) if r.psk_ccmp());
        crate::println!(
            "wlan-assoc: target {} ch={} rssi={} bi={} cap={:#x} rsn-psk-ccmp={} key={}",
            mac_text(bssid),
            target.channel,
            target.rssi,
            target.beacon.beacon_interval,
            target.beacon.capability,
            ok,
            key.is_some()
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
        // ath10k_add_interface for a STA without U-APSD: wake on rx, tx wake
        // threshold ALWAYS, unlimited PS-polls.
        for (name, p, v) in [
            ("sta ps rx_wake", t::sta_ps::PARAM_RX_WAKE_POLICY, t::sta_ps::RX_WAKE_POLICY_WAKE),
            ("sta ps tx_wake", t::sta_ps::PARAM_TX_WAKE_THRESHOLD, t::sta_ps::TX_WAKE_THRESHOLD_ALWAYS),
            ("sta ps pspoll", t::sta_ps::PARAM_PSPOLL_COUNT, t::sta_ps::PSPOLL_COUNT_NO_MAX),
        ] {
            actions.push_back(Action::Wmi(name, wmi::command(t::cmd::STA_POWERSAVE_PARAM, &t::sta_ps_param(VDEV, p, v))));
        }
        actions.push_back(Action::Wmi("vdev start", wmi::command(t::cmd::VDEV_START_REQUEST, &t::vdev_start(VDEV, bi, 0, &ch))));
        Ok(Self {
            mac,
            bssid,
            target,
            state: State::VdevStart,
            since: now,
            tries: 0,
            actions,
            aid: 0,
            outcome: None,
            mgmt_rx: 0,
            next_desc: 0,
            leave_desc: None,
            next_msdu: 0,
            key,
            way: None,
            eapol_rx: 0,
            authorized: false,
            net: None,
            pinged: false,
            failed_step: "assoc",
            rx: RxStats::default(),
        })
    }
    pub(super) fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }
    pub(super) fn outcome(&self) -> Option<Result<u16, Error>> {
        self.outcome
    }
    pub(super) fn authorized(&self) -> bool {
        self.authorized
    }
    pub(super) fn pinged(&self) -> bool {
        self.pinged
    }
    /// The step that failed, for the start-up failure line.
    pub(super) fn failed_step(&self) -> &'static str {
        self.failed_step
    }
    /// Per-reason receive counts (printed at the end of WLAN start).
    pub(super) fn rx_report(&self) {
        let r = &self.rx;
        crate::println!(
            "wlan-rx: msdus={} decap raw/nwifi/eth/llc={}/{}/{}/{} offload={} not-data={} short={} no-llc={} fcs={} decrypt={} mic={} len={} mcast={}",
            r.msdus, r.decap[0], r.decap[1], r.decap[2], r.decap[3], r.offload, r.not_data, r.short, r.no_llc, r.fcs, r.decrypt, r.mic, r.length, r.mcast
        );
        crate::println!(
            "wlan-rx: wrong-bssid={} not-from-ds={} wrong-da={} eapol={} ipv4={} arp={} other-type={} own-sa={}",
            r.wrong_bssid, r.not_from_ds, r.wrong_da, r.eapol, r.ipv4, r.arp, r.other_type, r.own_sa
        );
        if let Some(net) = self.net.as_ref() {
            net.report();
        }
    }
    fn fail(&mut self, why: &'static str, e: Error) {
        self.failed_step = why;
        crate::println!(
            "wlan-assoc: failed {why} state={:?} mgmt-rx={} eapol-rx={}",
            self.state,
            self.mgmt_rx,
            self.eapol_rx
        );
        self.state = State::Done;
        self.outcome = Some(Err(e));
        self.way = None;
    }
    fn mgmt(&mut self, name: &'static str, frame: Vec<u8>) -> u32 {
        let desc = self.next_desc;
        self.next_desc += 1;
        self.actions.push_back(Action::Mgmt(name, desc, frame));
        desc
    }
    fn data(&mut self, name: &'static str, eapol: &[u8]) -> u16 {
        let id = self.next_msdu;
        self.next_msdu = self.next_msdu.wrapping_add(1);
        self.actions.push_back(Action::Data(name, id, htt_tx::eapol_frame(self.bssid, self.mac, eapol)));
        id
    }
    /// Any data frame from HTT RX: EAPOL to the handshake, the rest to the
    /// network stage once the port is open.
    /// `info` is the rx descriptor's view; offloaded MSDUs have none and are
    /// native wifi (ath10k_htt_rx_h_rx_offload).
    pub(super) fn data_rx(&mut self, frame: &[u8], info: Option<htt_rx::RxInfo>, now: u64) {
        let r = &mut self.rx;
        r.msdus += 1;
        let decap = info.map_or(htt_rx::DECAP_NATIVE_WIFI, |i| i.decap);
        r.decap[usize::from(decap & 3)] += 1;
        if let Some(i) = info {
            let a = i.attention;
            r.fcs += u32::from(a & htt_rx::ATTENTION_FCS_ERR != 0);
            r.decrypt += u32::from(a & htt_rx::ATTENTION_DECRYPT_ERR != 0);
            r.mic += u32::from(a & htt_rx::ATTENTION_TKIP_MIC_ERR != 0);
            r.length += u32::from(a & htt_rx::ATTENTION_MPDU_LENGTH_ERR != 0);
            r.mcast += u32::from(a & htt_rx::ATTENTION_MCAST_BCAST != 0);
            if a & (htt_rx::ATTENTION_FCS_ERR | htt_rx::ATTENTION_DECRYPT_ERR | htt_rx::ATTENTION_TKIP_MIC_ERR) != 0 {
                return;
            }
        } else {
            r.offload += 1;
        }
        let l = match htt_tx::rx_llc(frame, decap) {
            Ok(l) => l,
            Err(d) => {
                match d {
                    htt_tx::RxDrop::NotData => r.not_data += 1,
                    htt_tx::RxDrop::Short => r.short += 1,
                    htt_tx::RxDrop::NoLlc => r.no_llc += 1,
                }
                return;
            }
        };
        // 802.11 forms: from the AP (FromDS, addr2 BSSID).
        if matches!(decap, htt_rx::DECAP_RAW | htt_rx::DECAP_NATIVE_WIFI) && frame.len() >= 16 {
            if frame[1] & 3 != 2 {
                r.not_from_ds += 1;
            }
            if frame[10..16] != self.bssid {
                r.wrong_bssid += 1;
            }
        }
        if l.dst != self.mac && l.dst[0] & 1 == 0 {
            r.wrong_da += 1;
        }
        // Our own broadcasts relayed by the AP: proof it decrypted them.
        if l.src == self.mac {
            r.own_sa += 1;
        }
        match l.ethertype {
            eapol::ETHERTYPE => r.eapol += 1,
            0x0800 => r.ipv4 += 1,
            0x0806 => r.arp += 1,
            _ => r.other_type += 1,
        }
        if l.ethertype != eapol::ETHERTYPE && self.authorized && r.dumped < 2 {
            r.dumped += 1;
            let head: String = frame.iter().take(32).map(|b| format!("{b:02x}")).collect();
            crate::println!("wlan-rx: msdu decap={decap} len={} {head}", frame.len());
        }
        if l.ethertype == eapol::ETHERTYPE {
            return self.eapol(l.payload, now);
        }
        if let Some(net) = self.net.as_mut() {
            net.rx(l, now);
        }
    }
    /// A WMI command left the queue: the network stage starts only once the
    /// AUTHORIZE peer parameter is out (ath10k_station_authorize before data).
    pub(super) fn wmi_sent(&mut self, name: &str, now: u64) {
        if self.state == State::Authorize && name == "authorize" {
            crate::println!("wlan-4way: authorize sent; port open t={}ms", ms(now));
            self.state = State::Net;
            self.since = now;
            self.net = Some(Net::new(self.mac, self.bssid, now));
        }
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
    fn leave(&mut self, now: u64) {
        self.state = State::Leave;
        self.since = now;
        let desc = self.mgmt("deauth", f::deauth(self.bssid, self.mac, f::REASON_DEAUTH_LEAVING));
        self.leave_desc = Some(desc);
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
                    crate::println!(
                        "wlan-assoc: tx desc={} status={} ({}) t={}ms",
                        c.desc_id,
                        c.status,
                        if c.status == 0 { "ack" } else { "no ack" },
                        ms(now)
                    );
                    if self.state == State::Leave && self.leave_desc == Some(c.desc_id) {
                        self.state = State::Done;
                        self.outcome = Some(Ok(self.aid));
                    }
                }
            }
            t::event::PEER_STA_KICKOUT => crate::println!("wlan-assoc: peer kickout t={}ms", ms(now)),
            t::event::PEER_ASSOC_CONF => crate::println!("wlan-assoc: peer assoc conf t={}ms", ms(now)),
            t::event::VDEV_INSTALL_KEY_COMPLETE => {
                crate::println!("wlan-4way: install key complete ({:?}) t={}ms", self.state, ms(now));
                self.key_installed(now);
            }
            s::event::MGMT_RX => {
                self.mgmt_rx += 1;
                let Ok(rx) = s::parse_mgmt_rx(body) else { return };
                if rx.dropped() {
                    return;
                }
                if let Ok(Some(reply)) = f::parse_reply(rx.frame, self.mac, self.bssid) {
                    self.reply(reply, rx.rssi(), now);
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
                if self.key.is_none() {
                    // No key module: leave cleanly.
                    return self.leave(now);
                }
                self.bss_assoc(capability, now);
            }
            (_, f::Reply::Deauth { reason }) | (_, f::Reply::Disassoc { reason }) => {
                crate::println!("wlan-assoc: {:?} from the AP reason={reason} t={}ms", reply, ms(now));
                if !matches!(self.state, State::Leave | State::Done) {
                    self.fail("dropped by the AP", Error::AccessDenied);
                }
            }
            _ => {}
        }
    }
    /// ath10k_bss_assoc: peer assoc for the AP, then vdev up.
    fn bss_assoc(&mut self, capability: u16, now: u64) {
        let e = &self.target.beacon.elements;
        let mut rates = e.rates.clone().unwrap_or_default();
        rates.extend_from_slice(e.ext_rates.as_deref().unwrap_or(&[]));
        let band_2ghz = self.target.channel <= 14;
        let pa = t::PeerAssoc {
            vdev: VDEV,
            mac: self.bssid,
            aid: u32::from(self.aid),
            flags: t::peer_flag::AUTH | t::peer_flag::NEED_PTK_4_WAY,
            caps: u32::from(capability),
            listen_interval: 1,
            nss: 1,
            phymode: u32::from(if band_2ghz { s::MODE_11G } else { s::MODE_11A }),
            legacy_rates: t::legacy_rates(band_2ghz, &rates),
        };
        match t::peer_assoc(&pa) {
            Ok(cmd) => {
                crate::println!("wlan-assoc: peer assoc rates={} flags={:#x}", pa.legacy_rates.len(), pa.flags);
                self.actions.push_back(Action::Wmi("peer assoc", wmi::command(t::cmd::PEER_ASSOC, &cmd)));
                self.actions.push_back(Action::Wmi(
                    "vdev up",
                    wmi::command(t::cmd::VDEV_UP, &t::vdev_up(VDEV, u32::from(self.aid), self.bssid)),
                ));
                // ath10k_bss_assoc's powersave workaround poke after vdev up, and
                // ath10k_mac_vif_setup_ps with power save off (as with
                // `iw set power_save off`): the station stays awake, so the AP
                // need not buffer unicast for it.
                self.actions.push_back(Action::Wmi(
                    "peer dummy_var",
                    wmi::command(t::cmd::PEER_SET_PARAM, &t::peer_set_param(VDEV, self.bssid, t::PEER_PARAM_DUMMY_VAR, 1)),
                ));
                self.actions.push_back(Action::Wmi(
                    "sta ps off",
                    wmi::command(t::cmd::STA_POWERSAVE_MODE, &t::sta_ps_mode(VDEV, t::sta_ps::MODE_DISABLED)),
                ));
                self.state = State::Msg1;
                self.since = now;
            }
            Err(_) => self.fail("peer assoc", Error::InvalidArgs),
        }
    }
    /// An EAPOL frame from the AP (HTT RX, native wifi or offloaded).
    pub(super) fn eapol(&mut self, bytes: &[u8], now: u64) {
        self.eapol_rx += 1;
        let Ok(k) = eapol::parse(bytes) else {
            crate::println!("wlan-4way: unreadable EAPOL ({} bytes)", bytes.len());
            return;
        };
        let info = k.key_info;
        let ack = info & eapol::KEY_INFO_ACK != 0;
        let mic = info & eapol::KEY_INFO_MIC != 0;
        let pairwise = info & eapol::KEY_INFO_PAIRWISE != 0;
        if info & eapol::KEY_INFO_VERSION_MASK != eapol::KEY_INFO_VERSION_HMAC_SHA1_AES || !pairwise || !ack {
            crate::println!("wlan-4way: ignored key frame info={info:#06x} t={}ms", ms(now));
            return;
        }
        match (self.state, mic) {
            (State::Msg1 | State::Msg3, false) => self.message_1(&k, now),
            (State::Msg3, true) => self.message_3(bytes, &k, now),
            _ => crate::println!("wlan-4way: key frame info={info:#06x} in {:?} ignored", self.state),
        }
    }
    fn message_1(&mut self, k: &eapol::KeyFrame, now: u64) {
        if self.key.is_none() {
            return;
        }
        // wpa_supplicant keeps its SNonce while the ANonce is unchanged.
        let snonce = match self.way.as_ref() {
            Some(w) if w.anonce == k.nonce => w.snonce,
            _ => {
                let mut n = [0u8; 32];
                if crate::random::fill(&mut n).is_err() {
                    return self.fail("no entropy for the SNonce", Error::NotSupported);
                }
                n
            }
        };
        let Some(key) = self.key.as_ref() else { return };
        let ptk = wpa::ptk(&key.pmk, self.bssid, self.mac, &k.nonce, &snonce);
        let msg2 = eapol::message_2(k.protocol_version, k.replay, &snonce, &f::RSN_PSK_CCMP, &ptk.kck);
        crate::println!(
            "wlan-4way: msg1 version={} info={:#06x} replay={} t={}ms",
            k.protocol_version,
            k.key_info,
            u64::from_be_bytes(k.replay),
            ms(now)
        );
        self.way = Some(FourWay { ptk, anonce: k.nonce, snonce, replay: k.replay, version: k.protocol_version, gtk: None, msg4: None });
        let id = self.data("eapol msg2", &msg2);
        crate::println!("wlan-4way: msg2 queued msdu={id} bytes={}", msg2.len());
        self.state = State::Msg3;
        self.since = now;
    }
    fn message_3(&mut self, bytes: &[u8], k: &eapol::KeyFrame, now: u64) {
        // Taken while checked: a failure drops (and zeroes) the PTK.
        let Some(mut w) = self.way.take() else { return };
        let needed = eapol::KEY_INFO_INSTALL | eapol::KEY_INFO_ENCRYPTED_KEY_DATA | eapol::KEY_INFO_SECURE;
        if k.key_info & needed != needed {
            crate::println!("wlan-4way: msg3 info={:#06x} lacks install/secure/encrypted", k.key_info);
            self.way = Some(w);
            return;
        }
        if !eapol::verify_mic(&w.ptk.kck, bytes) {
            crate::println!("wlan-4way: msg3 MIC mismatch (wrong passphrase or PMK)");
            return self.fail("message 3 MIC", Error::AccessDenied);
        }
        if k.replay <= w.replay || k.nonce != w.anonce {
            crate::println!("wlan-4way: msg3 replay/ANonce check failed");
            return self.fail("message 3 replay or ANonce", Error::AccessDenied);
        }
        let (rsn, gtk) = match eapol::message_3_key_data(&w.ptk.kek, k) {
            Ok(v) => v,
            Err(e) => {
                crate::println!("wlan-4way: msg3 key data {e:?}");
                return self.fail("message 3 key data", Error::InvalidArgs);
            }
        };
        let beacon_rsn = self.target.beacon.elements.rsn.as_deref().unwrap_or(&[]);
        let rsn_body = if rsn.first() == Some(&0x30) { &rsn[2.min(rsn.len())..] } else { &rsn[..] };
        let rsn_match = rsn_body == beacon_rsn;
        crate::println!(
            "wlan-4way: msg3 mic ok replay={} rsn-match={rsn_match} gtk id={} tx={} len={} t={}ms",
            u64::from_be_bytes(k.replay),
            gtk.key_id,
            gtk.tx,
            gtk.key.len(),
            ms(now)
        );
        if !rsn_match {
            return self.fail("message 3 RSN element differs from the beacon", Error::AccessDenied);
        }
        if gtk.key.len() != 16 {
            return self.fail("group key length", Error::NotSupported);
        }
        let msg4 = eapol::message_4(w.version, k.replay, &w.ptk.kck);
        let id = self.data("eapol msg4", &msg4);
        w.replay = k.replay;
        w.gtk = Some(gtk);
        w.msg4 = Some(id);
        self.way = Some(w);
        crate::println!("wlan-4way: msg4 queued msdu={id}");
        // wpa_supplicant_process_3_of_4 installs the PTK right after sending
        // message 4, without waiting for its TX status; message 4 carries
        // NO_ENCRYPT, so the new key cannot apply to it.
        self.install_pairwise(now);
    }
    /// HTT TX completion for data frames.
    pub(super) fn tx_done(&mut self, c: &htt_tx::TxCompl, now: u64) {
        let msg4 = self.way.as_ref().and_then(|w| w.msg4);
        let late = msg4.is_some_and(|id| c.msdu_ids.contains(&id));
        crate::println!(
            "wlan-4way: htt tx status={} msdus={:?}{} t={}ms",
            c.status,
            c.msdu_ids,
            if late { " (msg4)" } else { "" },
            ms(now)
        );
    }
    /// ath10k_set_key (SET_KEY, pairwise): the TK for the AP peer.
    fn install_pairwise(&mut self, now: u64) {
        let Some(w) = self.way.as_ref() else { return };
        match t::install_key(VDEV, self.bssid, 0, t::KEY_PAIRWISE, &w.ptk.tk) {
            Ok(cmd) => {
                self.actions.push_back(Action::Wmi("key pairwise", wmi::command(t::cmd::VDEV_INSTALL_KEY, &cmd)));
                self.state = State::KeyPairwise;
                self.since = now;
            }
            Err(_) => self.fail("pairwise key", Error::InvalidArgs),
        }
    }
    fn key_installed(&mut self, now: u64) {
        match self.state {
            State::KeyPairwise => {
                let Some(gtk) = self.way.as_ref().and_then(|w| w.gtk.as_ref()) else { return };
                match t::install_key(VDEV, self.bssid, u32::from(gtk.key_id), t::KEY_GROUP, &gtk.key) {
                    Ok(cmd) => {
                        self.actions.push_back(Action::Wmi("key group", wmi::command(t::cmd::VDEV_INSTALL_KEY, &cmd)));
                        self.state = State::KeyGroup;
                        self.since = now;
                    }
                    Err(_) => self.fail("group key", Error::InvalidArgs),
                }
            }
            State::KeyGroup => {
                // ath10k_station_authorize: the port opens.
                self.actions.push_back(Action::Wmi(
                    "authorize",
                    wmi::command(t::cmd::PEER_SET_PARAM, &t::peer_set_param(VDEV, self.bssid, t::PEER_PARAM_AUTHORIZE, 1)),
                ));
                crate::println!("wlan-4way: pairwise and group keys installed; authorizing t={}ms", ms(now));
                self.authorized = true;
                self.way = None;
                self.state = State::Authorize;
                self.since = now;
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
            State::Msg1 if waited > EAPOL_NS => self.fail("no EAPOL message 1", Error::TimedOut),
            State::Msg3 if waited > EAPOL_NS => self.fail("no EAPOL message 3", Error::TimedOut),
            State::Net => {
                if let Some(net) = self.net.as_mut() {
                    net.poll(now);
                    while let Some((name, mut frame)) = net.next_frame() {
                        // mac80211 marks frames it hands to hardware crypto
                        // Protected; the firmware adds the CCMP header and MIC.
                        frame[1] |= 0x40;
                        let id = self.next_msdu;
                        self.next_msdu = self.next_msdu.wrapping_add(1);
                        self.actions.push_back(Action::Data(name, id, frame));
                    }
                    match net.outcome() {
                        Some(Ok(())) => {
                            self.pinged = true;
                            self.state = State::Done;
                            self.outcome = Some(Ok(self.aid));
                        }
                        Some(Err(e)) => {
                            self.failed_step = net.failed_step();
                            self.state = State::Done;
                            self.outcome = Some(Err(e));
                        }
                        None => {}
                    }
                }
            }
            State::KeyPairwise | State::KeyGroup if waited > KEY_NS => self.fail("no install key completion", Error::TimedOut),
            State::Authorize if waited > STEP_NS => self.fail("authorize not sent", Error::TimedOut),
            State::Leave if waited > LEAVE_NS => {
                self.state = State::Done;
                self.outcome = Some(Ok(self.aid));
            }
            _ => {}
        }
    }
}
