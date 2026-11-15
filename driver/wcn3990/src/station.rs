//! The station over WMI and HTT after WMI ready, in the order mac80211, wpa_supplicant and ath10k drive WCN3990 (Linux
//! v6.12): the start-up commands (pdev parameters, channel list, regulatory domain, the STA vdev), passive scans, and
//! joining one BSS: vdev start, peer create, open authentication, association, peer assoc and vdev up, the WPA2 4-way
//! handshake over HTT data (`wpa`, `eapol`), keys and authorization; then Ethernet frames both ways, and leaving (deauth,
//! vdev down, peer delete, vdev stop). Pure state: `radio.rs` moves the commands and frames. Moved out of the kernel's
//! one-shot WLAN start-up (qcom_wlan_{scan,assoc}.rs, removed); DHCP is netd's. No key material is logged.
use crate::{Error, Result, ath_regd, eapol, htt_rx, htt_tx, ieee80211 as f, wmi, wmi_scan as s, wmi_sta as t, wpa};
use alloc::{collections::VecDeque, format, string::String, vec::Vec};

/// ath10k picks the first free vdev, 0, for the first interface.
pub const VDEV: u32 = 0;
/// mac80211 hw.conf.listen_interval = ath10k's max_listen_interval.
const LISTEN_INTERVAL: u16 = 5;
/// IEEE80211_AUTH_TIMEOUT / IEEE80211_ASSOC_TIMEOUT (HZ / 5) and tries.
const REPLY_NS: u64 = 200_000_000;
const TRIES: u32 = 3;
/// Bound on vdev start response, peer map and authorize, and on leaving.
const STEP_NS: u64 = 1_000_000_000;
/// Waits for EAPOL messages 1 and 3 from the AP (its own retry period is ~1 s).
const EAPOL_NS: u64 = 3_000_000_000;
/// Each install-key completion (ath10k_install_key waits 3 s).
const KEY_NS: u64 = 3_000_000_000;
/// A scan that has not completed by then has failed.
const SCAN_NS: u64 = 20_000_000_000;
const BSS_LIMIT: usize = 64;
const ETHERNET_HEADER: usize = 14;

/// What the station asks the radio to send.
#[derive(Debug, Eq, PartialEq)]
pub enum Action {
    Wmi(&'static str, Vec<u8>),
    /// A management frame for WMI management TX.
    Mgmt(&'static str, Vec<u8>),
    /// A native-wifi data frame for HTT TX; Protected frames are encrypted by the firmware (htt_tx::no_encrypt).
    Data(&'static str, Vec<u8>),
}

pub fn mac_text(m: [u8; 6]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}
fn freq(channel: u32) -> u16 {
    (if channel <= 14 { 2407 + 5 * channel } else { 5000 + 5 * channel }) as u16
}

/// The start-up commands after WMI ready (ath10k_start's pdev parameters, ath10k_regd_update, the STA vdev) and the
/// scan's channel plan. `random` is a fresh locally administered address, used when the firmware reports none (this
/// one doesn't, and the qcom,icnss node has no address).
pub fn setup(ready: &wmi::Ready, service: &wmi::ServiceReady, random: [u8; 6], log: &mut Vec<String>) -> Result<([u8; 6], Vec<(&'static str, Vec<u8>)>, Vec<u16>)> {
    let mac = if ready.mac == [0; 6] {
        let mut m = random;
        m[0] = (m[0] & !0x01) | 0x02;
        log.push(format!("wlan-mac: {} (random per start; none from firmware or DT)", mac_text(m)));
        m
    } else {
        ready.mac
    };
    let channels = s::world_channels(service.channels[2], service.channels[3]);
    let mut commands = Vec::new();
    for (_, id, value) in s::start_params(service) {
        commands.push(("param", wmi::command(s::PDEV_SET_PARAM_CMDID, &s::pdev_set_param(id, value))));
    }
    commands.push(("channel list", wmi::command(s::cmd::SCAN_CHAN_LIST, &s::channel_list(&channels)?)));
    match ath_regd::init(service.eeprom_rd as u16) {
        Ok(pair) => {
            log.push(format!(
                "wlan-reg: eeprom_rd={:#x} regdomain={:#x} alpha2={} world={}",
                service.eeprom_rd,
                pair.reg_domain,
                String::from_utf8_lossy(&pair.alpha2),
                pair.world
            ));
            commands.push(("regdomain", wmi::command(s::cmd::PDEV_SET_REGDOMAIN, &s::set_regdomain(&pair))));
        }
        // ath_regd_init fails and ath10k refuses to register; send no domain.
        Err(_) => log.push(format!("wlan-reg: eeprom_rd={:#x} not in the ath tables; no regdomain sent", service.eeprom_rd)),
    }
    commands.push(("vdev create", wmi::command(s::cmd::VDEV_CREATE, &s::vdev_create(VDEV, s::VDEV_TYPE_STA, 0, mac))));
    Ok((mac, commands, channels.iter().map(|c| c.freq).collect()))
}

/// How a BSS protects its traffic, as far as this station is concerned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protection {
    Open,
    Wpa2Psk,
    /// Anything else (WEP, WPA1, SAE-only, enterprise): seen, never joined.
    Other,
}

/// One BSS heard in a scan, with what joining it takes.
#[derive(Clone, Debug)]
pub struct Seen {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    pub channel: u32,
    pub rssi: i32,
    pub protection: Protection,
    pub beacon: Option<f::Beacon>,
}
impl Seen {
    pub fn frequency(&self) -> u16 {
        freq(self.channel)
    }
}

/// One passive scan (ath10k_hw_scan for a request without SSIDs): beacons and probe responses from WMI management RX
/// and HTT until the scan completes.
pub struct Scan {
    pub bss: Vec<Seen>,
    started_at: u64,
    started: bool,
    current_freq: u32,
    pub frames: u32,
}
impl Scan {
    /// The start-scan command for `freqs`, and the scan that collects its results.
    pub fn new(freqs: &[u16], now: u64) -> Result<(Self, Vec<u8>)> {
        let command = wmi::command(s::cmd::START_SCAN, &s::start_passive_scan(VDEV, freqs)?);
        Ok((Self { bss: Vec::new(), started_at: now, started: false, current_freq: 0, frames: 0 }, command))
    }
    /// A WMI event; Ok(true) once the scan has completed.
    pub fn event(&mut self, id: u32, body: &[u8], now: u64) -> Result<bool> {
        match id {
            s::event::SCAN => {
                let e = s::parse_scan_event(body)?;
                self.started |= e.kind & s::scan_event::STARTED != 0;
                if e.kind & s::scan_event::FOREIGN_CHANNEL != 0 {
                    self.current_freq = e.freq;
                }
                if e.kind & s::scan_event::START_FAILED != 0 {
                    return Err(Error::Remote { result: 1, error: e.reason as u16 });
                }
                if e.kind & s::scan_event::COMPLETED != 0 {
                    self.bss.sort_by(|a, b| b.rssi.cmp(&a.rssi));
                    return Ok(true);
                }
            }
            s::event::MGMT_RX => {
                self.frames += 1;
                if let Ok(rx) = s::parse_mgmt_rx(body)
                    && !rx.dropped()
                {
                    self.add(rx.frame, rx.channel, rx.rssi());
                }
            }
            _ => {}
        }
        if now.saturating_sub(self.started_at) > SCAN_NS {
            return Err(Error::Uncertain);
        }
        Ok(false)
    }
    /// One 802.11 frame from the HTT RX ring: RSSI is rx_ppdu_start.rssi_comb over the noise floor, as ath10k
    /// reports it.
    pub fn htt_frame(&mut self, frame: &[u8], rssi_comb: u8) {
        let rssi = s::NOISE_FLOOR + i32::from(rssi_comb);
        self.add(frame, s::frequency_channel(self.current_freq as u16).into(), rssi);
    }
    /// Whether the scan has been running too long to be waited for.
    pub fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.started_at) > SCAN_NS
    }
    fn add(&mut self, frame: &[u8], channel: u32, rssi: i32) {
        let Ok(Some(b)) = s::parse_bss(frame) else { return };
        let channel = b.ds_channel.map_or(channel, u32::from);
        let beacon = f::parse_beacon(frame).ok().flatten();
        let protection = match beacon.as_ref() {
            Some(beacon) if f::is_open(beacon) => Protection::Open,
            Some(beacon) if f::is_wpa2_psk(beacon) => Protection::Wpa2Psk,
            _ => Protection::Other,
        };
        if let Some(old) = self.bss.iter_mut().find(|x| x.bssid == b.bssid) {
            if rssi > old.rssi {
                old.rssi = rssi;
                old.channel = channel;
                if beacon.is_some() {
                    old.beacon = beacon;
                    old.protection = protection;
                }
            }
        } else if self.bss.len() < BSS_LIMIT {
            self.bss.push(Seen { bssid: b.bssid, ssid: b.ssid, channel, rssi, protection, beacon });
        }
    }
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
    Up,
    Leaving,
    Down,
}

/// Where a join stands, as the control API reports a link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Link {
    Associating,
    Authenticating,
    Up,
    Leaving,
    Down,
}

struct FourWay {
    ptk: wpa::Ptk,
    anonce: [u8; 32],
    snonce: [u8; 32],
    replay: [u8; 8],
    version: u8,
    gtk: Option<eapol::Gtk>,
}

/// Joining one BSS and, once joined, its link: from vdev start to an open port, then Ethernet frames, then leaving.
pub struct Join {
    mac: [u8; 6],
    bssid: [u8; 6],
    target: Seen,
    beacon: f::Beacon,
    pmk: Option<[u8; 32]>,
    state: State,
    since: u64,
    tries: u32,
    actions: VecDeque<Action>,
    aid: u16,
    way: Option<FourWay>,
    random: fn(&mut [u8]) -> bool,
    /// What exists on the firmware's side, for leaving: the vdev started, the peer, the vdev up.
    started: bool,
    peer: bool,
    up: bool,
    leave_since: u64,
    /// Why the join ended, if it did not end by `leave`.
    pub failure: Option<&'static str>,
    pub log: Vec<String>,
    pub dropped: u32,
}
impl Join {
    /// `pmk`: the network's WPA2 PMK (wpa::psk_pmk from the saved passphrase), or None for an open network. `random`
    /// fills SNonces.
    pub fn new(mac: [u8; 6], target: Seen, pmk: Option<[u8; 32]>, random: fn(&mut [u8]) -> bool, now: u64) -> Result<Self> {
        let beacon = target.beacon.clone().ok_or(Error::Missing)?;
        match (target.protection, pmk.is_some()) {
            (Protection::Open, false) | (Protection::Wpa2Psk, true) => {}
            _ => return Err(Error::Unsupported),
        }
        let ch = t::VdevChannel {
            freq: freq(target.channel),
            mode: if target.channel <= 14 { s::MODE_11G } else { s::MODE_11A },
            max_power: 40,
            max_reg_power: 40,
            antenna_gain: 0,
        };
        let bi = u32::from(beacon.beacon_interval);
        let mut actions = VecDeque::new();
        for (name, p, v) in [
            ("vdev param def_keyid", t::vdev_param::DEF_KEYID, 0),
            ("vdev param tx_encap", t::vdev_param::TX_ENCAP_TYPE, t::TXRX_NATIVE_WIFI),
            ("vdev param beacon_interval", t::vdev_param::BEACON_INTERVAL, bi),
        ] {
            actions.push_back(Action::Wmi(name, wmi::command(t::cmd::VDEV_SET_PARAM, &t::vdev_set_param(VDEV, p, v))));
        }
        // ath10k_add_interface for a STA without U-APSD: wake on rx, tx wake threshold ALWAYS, unlimited PS-polls.
        for (name, p, v) in [
            ("sta ps rx_wake", t::sta_ps::PARAM_RX_WAKE_POLICY, t::sta_ps::RX_WAKE_POLICY_WAKE),
            ("sta ps tx_wake", t::sta_ps::PARAM_TX_WAKE_THRESHOLD, t::sta_ps::TX_WAKE_THRESHOLD_ALWAYS),
            ("sta ps pspoll", t::sta_ps::PARAM_PSPOLL_COUNT, t::sta_ps::PSPOLL_COUNT_NO_MAX),
        ] {
            actions.push_back(Action::Wmi(name, wmi::command(t::cmd::STA_POWERSAVE_PARAM, &t::sta_ps_param(VDEV, p, v))));
        }
        actions.push_back(Action::Wmi("vdev start", wmi::command(t::cmd::VDEV_START_REQUEST, &t::vdev_start(VDEV, bi, 0, &ch))));
        let log = alloc::vec![format!(
            "wlan-join: {} ch={} rssi={} {:?}",
            mac_text(target.bssid),
            target.channel,
            target.rssi,
            target.protection
        )];
        Ok(Self {
            mac,
            bssid: target.bssid,
            target,
            beacon,
            pmk,
            state: State::VdevStart,
            since: now,
            tries: 0,
            actions,
            aid: 0,
            way: None,
            random,
            started: false,
            peer: false,
            up: false,
            leave_since: 0,
            failure: None,
            log,
            dropped: 0,
        })
    }
    pub fn target(&self) -> &Seen {
        &self.target
    }
    pub fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }
    pub fn link(&self) -> Link {
        match self.state {
            State::VdevStart | State::PeerMap | State::Auth | State::Assoc => Link::Associating,
            State::Msg1 | State::Msg3 | State::KeyPairwise | State::KeyGroup | State::Authorize => Link::Authenticating,
            State::Up => Link::Up,
            State::Leaving => Link::Leaving,
            State::Down => Link::Down,
        }
    }
    /// Leave the BSS: deauthentication if associated, then vdev down, peer delete and vdev stop, as far as each was
    /// reached; Down once the vdev has stopped.
    pub fn leave(&mut self, why: Option<&'static str>, now: u64) {
        if matches!(self.state, State::Leaving | State::Down) {
            return;
        }
        if self.failure.is_none() {
            self.failure = why;
        }
        if let Some(why) = why {
            self.log.push(format!("wlan-join: leaving: {why}"));
        }
        self.way = None;
        if self.aid != 0 {
            self.actions.push_back(Action::Mgmt("deauth", f::deauth(self.bssid, self.mac, f::REASON_DEAUTH_LEAVING)));
        }
        if self.up {
            self.actions.push_back(Action::Wmi("vdev down", wmi::command(t::cmd::VDEV_DOWN, &t::vdev_down(VDEV))));
        }
        if self.peer {
            self.actions.push_back(Action::Wmi("peer delete", wmi::command(t::cmd::PEER_DELETE, &t::peer_delete(VDEV, self.bssid))));
        }
        if self.started {
            self.actions.push_back(Action::Wmi("vdev stop", wmi::command(t::cmd::VDEV_STOP, &t::vdev_stop(VDEV))));
            self.state = State::Leaving;
            self.leave_since = now;
        } else {
            self.state = State::Down;
        }
        self.up = false;
        self.peer = false;
    }
    fn fail(&mut self, why: &'static str, now: u64) {
        self.leave(Some(why), now);
    }
    fn mgmt(&mut self, name: &'static str, frame: Vec<u8>) {
        self.actions.push_back(Action::Mgmt(name, frame));
    }
    /// An Ethernet frame from netd, as a native-wifi data frame to the AP; None until the port is open.
    pub fn data_tx(&mut self, ethernet: &[u8]) -> Option<Vec<u8>> {
        if self.state != State::Up || ethernet.len() < ETHERNET_HEADER {
            return None;
        }
        let mut dst = [0; 6];
        dst.copy_from_slice(&ethernet[..6]);
        let ethertype = u16::from_be_bytes([ethernet[12], ethernet[13]]);
        let mut frame = htt_tx::llc_frame(self.bssid, self.mac, dst, ethertype, &ethernet[ETHERNET_HEADER..]);
        if self.pmk.is_some() {
            // mac80211 marks frames it hands to hardware crypto Protected; the firmware adds the CCMP header and MIC.
            frame[1] |= 0x40;
        }
        Some(frame)
    }
    /// A data frame from HTT RX: EAPOL to the handshake; once the port is open, the rest as an Ethernet frame for netd.
    /// `info` is the rx descriptor's view; offloaded MSDUs have none and are native wifi.
    pub fn data_rx(&mut self, frame: &[u8], info: Option<htt_rx::RxInfo>, now: u64) -> Option<Vec<u8>> {
        let decap = info.map_or(htt_rx::DECAP_NATIVE_WIFI, |i| i.decap);
        if let Some(i) = info
            && i.attention & (htt_rx::ATTENTION_FCS_ERR | htt_rx::ATTENTION_DECRYPT_ERR | htt_rx::ATTENTION_TKIP_MIC_ERR) != 0
        {
            self.dropped += 1;
            return None;
        }
        let Ok(l) = htt_tx::rx_llc(frame, decap) else {
            self.dropped += 1;
            return None;
        };
        if l.ethertype == eapol::ETHERTYPE {
            let payload = l.payload.to_vec();
            self.eapol(&payload, now);
            return None;
        }
        if self.state != State::Up || l.src == self.mac {
            return None;
        }
        let mut out = Vec::with_capacity(ETHERNET_HEADER + l.payload.len());
        out.extend_from_slice(&l.dst);
        out.extend_from_slice(&l.src);
        out.extend_from_slice(&l.ethertype.to_be_bytes());
        out.extend_from_slice(l.payload);
        Some(out)
    }
    /// A WMI command left the queue: the port opens once AUTHORIZE is out (ath10k_station_authorize before data).
    pub fn wmi_sent(&mut self, name: &str, now: u64) {
        if self.state == State::Authorize && name == "authorize" {
            self.log.push(String::from("wlan-join: authorized; port open"));
            self.state = State::Up;
            self.since = now;
        }
    }
    fn send_auth(&mut self, now: u64) {
        self.state = State::Auth;
        self.tries += 1;
        self.since = now;
        self.mgmt("auth", f::auth_open(self.bssid, self.mac));
    }
    fn send_assoc(&mut self, now: u64) {
        match f::assoc_request_for(self.bssid, self.mac, &self.beacon, self.target.channel <= 14, LISTEN_INTERVAL) {
            Ok(frame) => {
                self.state = State::Assoc;
                self.tries += 1;
                self.since = now;
                self.mgmt("assoc req", frame);
            }
            Err(_) => self.fail("building the association request", now),
        }
    }
    /// HTT peer map: ath10k_wait_for_peer_created.
    pub fn peer_map(&mut self, p: t::PeerMap, now: u64) {
        if self.state == State::PeerMap && p.mac == self.bssid {
            self.tries = 0;
            self.send_auth(now);
        }
    }
    /// A WMI event while joining or joined; management RX is consumed here.
    pub fn wmi_event(&mut self, id: u32, body: &[u8], now: u64) {
        match id {
            t::event::VDEV_START_RESP => {
                if self.state != State::VdevStart {
                    return;
                }
                match t::parse_vdev_start_resp(body) {
                    Ok(r) if r.status == 0 => {
                        self.started = true;
                        self.peer = true;
                        self.state = State::PeerMap;
                        self.since = now;
                        self.actions.push_back(Action::Wmi(
                            "peer create",
                            wmi::command(t::cmd::PEER_CREATE, &t::peer_create(VDEV, self.bssid, t::PEER_TYPE_DEFAULT)),
                        ));
                    }
                    _ => self.fail("vdev start refused", now),
                }
            }
            t::event::VDEV_STOPPED if self.state == State::Leaving => {
                self.started = false;
                self.state = State::Down;
            }
            t::event::PEER_STA_KICKOUT if self.state == State::Up => self.fail("the AP stopped answering", now),
            t::event::VDEV_INSTALL_KEY_COMPLETE => self.key_installed(now),
            s::event::MGMT_RX => {
                let Ok(rx) = s::parse_mgmt_rx(body) else { return };
                if rx.dropped() {
                    return;
                }
                if let Ok(Some(reply)) = f::parse_reply(rx.frame, self.mac, self.bssid) {
                    self.reply(reply, now);
                }
            }
            _ => {}
        }
    }
    fn reply(&mut self, reply: f::Reply, now: u64) {
        match (self.state, reply) {
            (State::Auth, f::Reply::Auth { algorithm, transaction, status }) => {
                if algorithm != 0 || transaction != 2 {
                    return;
                }
                if status != 0 {
                    return self.fail("authentication refused", now);
                }
                self.tries = 0;
                self.send_assoc(now);
            }
            (State::Assoc, f::Reply::Assoc { capability, status, aid, .. }) => {
                if status != 0 {
                    return self.fail("association refused", now);
                }
                self.aid = aid;
                self.log.push(format!("wlan-join: associated aid={aid}"));
                self.bss_assoc(capability, now);
            }
            (State::Leaving | State::Down, _) => {}
            (_, f::Reply::Deauth { .. }) | (_, f::Reply::Disassoc { .. }) => {
                // The AP ended it: there is nothing to deauthenticate from.
                self.aid = 0;
                self.fail("dropped by the AP", now);
            }
            _ => {}
        }
    }
    /// ath10k_bss_assoc: peer assoc for the AP, then vdev up; with power save off (as `iw set power_save off`).
    fn bss_assoc(&mut self, capability: u16, now: u64) {
        let e = &self.beacon.elements;
        let mut rates = e.rates.clone().unwrap_or_default();
        rates.extend_from_slice(e.ext_rates.as_deref().unwrap_or(&[]));
        let band_2ghz = self.target.channel <= 14;
        let wpa2 = self.pmk.is_some();
        let pa = t::PeerAssoc {
            vdev: VDEV,
            mac: self.bssid,
            aid: u32::from(self.aid),
            flags: t::peer_flag::AUTH | if wpa2 { t::peer_flag::NEED_PTK_4_WAY } else { 0 },
            caps: u32::from(capability),
            listen_interval: 1,
            nss: 1,
            phymode: u32::from(if band_2ghz { s::MODE_11G } else { s::MODE_11A }),
            legacy_rates: t::legacy_rates(band_2ghz, &rates),
        };
        let Ok(cmd) = t::peer_assoc(&pa) else { return self.fail("peer assoc", now) };
        self.actions.push_back(Action::Wmi("peer assoc", wmi::command(t::cmd::PEER_ASSOC, &cmd)));
        self.actions.push_back(Action::Wmi("vdev up", wmi::command(t::cmd::VDEV_UP, &t::vdev_up(VDEV, u32::from(self.aid), self.bssid))));
        self.up = true;
        self.actions.push_back(Action::Wmi(
            "peer dummy_var",
            wmi::command(t::cmd::PEER_SET_PARAM, &t::peer_set_param(VDEV, self.bssid, t::PEER_PARAM_DUMMY_VAR, 1)),
        ));
        self.actions.push_back(Action::Wmi("sta ps off", wmi::command(t::cmd::STA_POWERSAVE_MODE, &t::sta_ps_mode(VDEV, t::sta_ps::MODE_DISABLED))));
        self.since = now;
        if wpa2 {
            self.state = State::Msg1;
        } else {
            self.authorize(now);
        }
    }
    fn authorize(&mut self, now: u64) {
        self.actions.push_back(Action::Wmi(
            "authorize",
            wmi::command(t::cmd::PEER_SET_PARAM, &t::peer_set_param(VDEV, self.bssid, t::PEER_PARAM_AUTHORIZE, 1)),
        ));
        self.state = State::Authorize;
        self.since = now;
    }
    /// An EAPOL frame from the AP.
    fn eapol(&mut self, bytes: &[u8], now: u64) {
        let Ok(k) = eapol::parse(bytes) else { return };
        let info = k.key_info;
        let ack = info & eapol::KEY_INFO_ACK != 0;
        let mic = info & eapol::KEY_INFO_MIC != 0;
        let pairwise = info & eapol::KEY_INFO_PAIRWISE != 0;
        if info & eapol::KEY_INFO_VERSION_MASK != eapol::KEY_INFO_VERSION_HMAC_SHA1_AES || !pairwise || !ack {
            return;
        }
        match (self.state, mic) {
            (State::Msg1 | State::Msg3, false) => self.message_1(&k, now),
            (State::Msg3, true) => self.message_3(bytes, &k, now),
            _ => {}
        }
    }
    fn message_1(&mut self, k: &eapol::KeyFrame, now: u64) {
        let Some(pmk) = self.pmk else { return };
        // wpa_supplicant keeps its SNonce while the ANonce is unchanged.
        let snonce = match self.way.as_ref() {
            Some(w) if w.anonce == k.nonce => w.snonce,
            _ => {
                let mut n = [0u8; 32];
                if !(self.random)(&mut n) {
                    return self.fail("no entropy for the SNonce", now);
                }
                n
            }
        };
        let ptk = wpa::ptk(&pmk, self.bssid, self.mac, &k.nonce, &snonce);
        let msg2 = eapol::message_2(k.protocol_version, k.replay, &snonce, &f::RSN_PSK_CCMP, &ptk.kck);
        self.way = Some(FourWay { ptk, anonce: k.nonce, snonce, replay: k.replay, version: k.protocol_version, gtk: None });
        self.actions.push_back(Action::Data("eapol msg2", htt_tx::eapol_frame(self.bssid, self.mac, &msg2)));
        self.state = State::Msg3;
        self.since = now;
    }
    fn message_3(&mut self, bytes: &[u8], k: &eapol::KeyFrame, now: u64) {
        // Taken while checked: a failure drops (and zeroes) the PTK.
        let Some(mut w) = self.way.take() else { return };
        let needed = eapol::KEY_INFO_INSTALL | eapol::KEY_INFO_ENCRYPTED_KEY_DATA | eapol::KEY_INFO_SECURE;
        if k.key_info & needed != needed {
            self.way = Some(w);
            return;
        }
        if !eapol::verify_mic(&w.ptk.kck, bytes) {
            return self.fail("wrong passphrase (message 3 MIC)", now);
        }
        if k.replay <= w.replay || k.nonce != w.anonce {
            return self.fail("message 3 replay or ANonce", now);
        }
        let Ok((rsn, gtk)) = eapol::message_3_key_data(&w.ptk.kek, k) else {
            return self.fail("message 3 key data", now);
        };
        let beacon_rsn = self.beacon.elements.rsn.as_deref().unwrap_or(&[]);
        let rsn_body = if rsn.first() == Some(&0x30) { &rsn[2.min(rsn.len())..] } else { &rsn[..] };
        if rsn_body != beacon_rsn {
            return self.fail("message 3 RSN element differs from the beacon", now);
        }
        if gtk.key.len() != 16 {
            return self.fail("group key length", now);
        }
        let msg4 = eapol::message_4(w.version, k.replay, &w.ptk.kck);
        self.actions.push_back(Action::Data("eapol msg4", htt_tx::eapol_frame(self.bssid, self.mac, &msg4)));
        w.replay = k.replay;
        w.gtk = Some(gtk);
        // wpa_supplicant_process_3_of_4 installs the PTK right after sending message 4, without waiting for its TX
        // status; message 4 carries NO_ENCRYPT, so the new key cannot apply to it.
        match t::install_key(VDEV, self.bssid, 0, t::KEY_PAIRWISE, &w.ptk.tk) {
            Ok(cmd) => {
                self.actions.push_back(Action::Wmi("key pairwise", wmi::command(t::cmd::VDEV_INSTALL_KEY, &cmd)));
                self.state = State::KeyPairwise;
                self.since = now;
                self.way = Some(w);
            }
            Err(_) => self.fail("pairwise key", now),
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
                    Err(_) => self.fail("group key", now),
                }
            }
            State::KeyGroup => {
                self.way = None;
                self.authorize(now);
            }
            _ => {}
        }
    }
    /// Timeouts and retries (ieee80211_sta_work's auth/assoc timers).
    pub fn poll(&mut self, now: u64) {
        let waited = now.saturating_sub(self.since);
        match self.state {
            State::VdevStart if waited > STEP_NS => self.fail("no vdev start response", now),
            State::PeerMap if waited > STEP_NS => self.fail("no peer map", now),
            State::Auth | State::Assoc if waited > REPLY_NS => {
                if self.tries >= TRIES {
                    let what = if self.state == State::Auth { "no authentication response" } else { "no association response" };
                    self.fail(what, now);
                } else if self.state == State::Auth {
                    self.send_auth(now);
                } else {
                    self.send_assoc(now);
                }
            }
            State::Msg1 if waited > EAPOL_NS => self.fail("no EAPOL message 1", now),
            State::Msg3 if waited > EAPOL_NS => self.fail("no EAPOL message 3 (wrong passphrase?)", now),
            State::KeyPairwise | State::KeyGroup if waited > KEY_NS => self.fail("no install key completion", now),
            State::Authorize if waited > STEP_NS => self.fail("authorize not sent", now),
            State::Leaving if now.saturating_sub(self.leave_since) > STEP_NS => {
                self.log.push(String::from("wlan-join: no vdev stopped event; down anyway"));
                self.started = false;
                self.state = State::Down;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{eapol::*, wpa::{aes_key_wrap, psk_pmk}};
    use alloc::vec;

    const AP: [u8; 6] = [0x02, 0, 0, 0, 0x0a, 0x01];
    const US: [u8; 6] = [0x02, 0, 0, 0, 0x0b, 0x02];
    const ANONCE: [u8; 32] = [0x11; 32];

    fn random(out: &mut [u8]) -> bool {
        out.fill(0x22);
        true
    }
    fn seen(protection: Protection) -> Seen {
        let rsn = (protection == Protection::Wpa2Psk).then(|| f::RSN_PSK_CCMP[2..].to_vec());
        let capability = 1 | if rsn.is_some() { f::CAP_PRIVACY } else { 0 };
        let elements = f::Elements { ssid: Some(b"home".to_vec()), rates: Some(vec![0x82, 0x84, 0x8b, 0x96]), rsn, ..Default::default() };
        let beacon = f::Beacon { bssid: AP, beacon_interval: 100, capability, elements };
        Seen { bssid: AP, ssid: b"home".to_vec(), channel: 6, rssi: -50, protection, beacon: Some(beacon) }
    }
    fn wmi_names(j: &mut Join) -> Vec<&'static str> {
        let mut names = Vec::new();
        while let Some(a) = j.next_action() {
            names.push(match a {
                Action::Wmi(n, _) | Action::Mgmt(n, _) | Action::Data(n, _) => n,
            });
        }
        names
    }
    /// As the AP: message 1, and message 3 with the GTK, under the PTK `pmk` gives with the station's SNonce.
    fn ap_messages(pmk: &[u8; 32]) -> (Vec<u8>, Vec<u8>) {
        let msg1 = build(2, 2 | KEY_INFO_PAIRWISE | KEY_INFO_ACK, 16, [0, 0, 0, 0, 0, 0, 0, 1], &ANONCE, &[]);
        let auth = crate::wpa::ptk(pmk, AP, US, &ANONCE, &[0x22; 32]);
        let mut plain = f::RSN_PSK_CCMP.to_vec();
        plain.extend_from_slice(&[EID_VENDOR, 6 + 16, 0x00, 0x0f, 0xac, KDE_GTK, 1, 0]);
        plain.extend_from_slice(&[0x5a; 16]);
        plain.push(EID_VENDOR);
        while plain.len() % 8 != 0 {
            plain.push(0);
        }
        let wrapped = aes_key_wrap(&auth.kek, &plain).unwrap();
        let info = 2 | KEY_INFO_PAIRWISE | KEY_INFO_INSTALL | KEY_INFO_ACK | KEY_INFO_MIC | KEY_INFO_SECURE | KEY_INFO_ENCRYPTED_KEY_DATA;
        (msg1, sign(&auth.kck, build(2, info, 16, [0, 0, 0, 0, 0, 0, 0, 2], &ANONCE, &wrapped)))
    }

    #[test]
    fn a_join_needs_the_key_its_network_takes() {
        let pmk = Some([1; 32]);
        assert!(Join::new(US, seen(Protection::Open), pmk, random, 0).is_err());
        assert!(Join::new(US, seen(Protection::Wpa2Psk), None, random, 0).is_err());
        assert!(Join::new(US, seen(Protection::Other), pmk, random, 0).is_err());
        let mut j = Join::new(US, seen(Protection::Wpa2Psk), pmk, random, 0).unwrap();
        assert_eq!(wmi_names(&mut j).last(), Some(&"vdev start"));
        assert_eq!(j.link(), Link::Associating);
    }

    #[test]
    fn the_four_way_handshake_from_the_saved_passphrase_opens_the_port() {
        // A public test passphrase (IEEE 802.11-2020 J.4), derived at join time as the owner does.
        let pmk = psk_pmk(b"ThisIsAPassword", b"home");
        let mut j = Join::new(US, seen(Protection::Wpa2Psk), Some(pmk), random, 0).unwrap();
        (j.state, j.started, j.peer, j.up, j.aid) = (State::Msg1, true, true, true, 1);
        wmi_names(&mut j);
        let (msg1, msg3) = ap_messages(&pmk);
        j.eapol(&msg1, 1);
        let Some(Action::Data("eapol msg2", frame)) = j.next_action() else { panic!("no message 2") };
        let auth = crate::wpa::ptk(&pmk, AP, US, &ANONCE, &[0x22; 32]);
        assert!(verify_mic(&auth.kck, htt_tx::eapol_payload(&frame).unwrap()));
        j.eapol(&msg3, 2);
        assert_eq!(wmi_names(&mut j), ["eapol msg4", "key pairwise"]);
        j.key_installed(3);
        assert_eq!(wmi_names(&mut j), ["key group"]);
        j.key_installed(4);
        assert_eq!(wmi_names(&mut j), ["authorize"]);
        assert_eq!(j.link(), Link::Authenticating);
        j.wmi_sent("authorize", 5);
        assert_eq!(j.link(), Link::Up);
    }

    #[test]
    fn a_wrong_passphrase_leaves_and_says_why() {
        let pmk = psk_pmk(b"ThisIsAPassword", b"home");
        let mut j = Join::new(US, seen(Protection::Wpa2Psk), Some(psk_pmk(b"not the password", b"home")), random, 0).unwrap();
        (j.state, j.started, j.peer, j.up, j.aid) = (State::Msg1, true, true, true, 1);
        wmi_names(&mut j);
        let (msg1, msg3) = ap_messages(&pmk);
        j.eapol(&msg1, 1);
        j.eapol(&msg3, 2);
        assert_eq!(j.failure, Some("wrong passphrase (message 3 MIC)"));
        assert_eq!(wmi_names(&mut j), ["eapol msg2", "deauth", "vdev down", "peer delete", "vdev stop"]);
        assert_eq!(j.link(), Link::Leaving);
        j.wmi_event(t::event::VDEV_STOPPED, &[], 3);
        assert_eq!(j.link(), Link::Down);
    }

    #[test]
    fn ethernet_frames_both_ways_once_the_port_is_open() {
        let mut j = Join::new(US, seen(Protection::Wpa2Psk), Some([1; 32]), random, 0).unwrap();
        let mut ethernet = vec![0xff; 6];
        ethernet.extend_from_slice(&US);
        ethernet.extend_from_slice(&0x0800u16.to_be_bytes());
        ethernet.extend_from_slice(b"an IPv4 packet");
        assert_eq!(j.data_tx(&ethernet), None, "no data before the port opens");
        j.state = State::Up;
        let frame = j.data_tx(&ethernet).unwrap();
        // ToDS data, Protected for the firmware's CCMP, addr1 the AP, then LLC/SNAP and the payload.
        assert_eq!(frame[..2], [0x08, 0x41]);
        assert_eq!(frame[4..10], AP);
        assert_eq!(frame[16..22], [0xff; 6]);
        assert_eq!(frame[24..32], [0xaa, 0xaa, 0x03, 0, 0, 0, 0x08, 0x00]);
        // From the AP (FromDS: addr1 us, addr2 BSSID, addr3 the sender), native wifi as the firmware decaps it.
        let mut rx = vec![0x08, 0x02, 0, 0];
        rx.extend_from_slice(&US);
        rx.extend_from_slice(&AP);
        rx.extend_from_slice(&[0x02, 0, 0, 0, 0, 9]);
        rx.extend_from_slice(&[0, 0, 0xaa, 0xaa, 0x03, 0, 0, 0, 0x08, 0x06]);
        rx.extend_from_slice(b"an ARP reply");
        let back = j.data_rx(&rx, None, 1).unwrap();
        assert_eq!(back[..6], US);
        assert_eq!(back[6..12], [0x02, 0, 0, 0, 0, 9]);
        assert_eq!(back[12..14], [0x08, 0x06]);
        assert_eq!(&back[14..], b"an ARP reply");
    }

    #[test]
    fn an_open_network_is_authorized_after_association_without_a_handshake() {
        let mut j = Join::new(US, seen(Protection::Open), None, random, 0).unwrap();
        (j.state, j.started, j.peer) = (State::Assoc, true, true);
        wmi_names(&mut j);
        j.reply(f::Reply::Assoc { reassoc: false, capability: 1, status: 0, aid: 3 }, 1);
        assert_eq!(wmi_names(&mut j), ["peer assoc", "vdev up", "peer dummy_var", "sta ps off", "authorize"]);
        j.wmi_sent("authorize", 2);
        assert_eq!(j.link(), Link::Up);
        let mut ethernet = vec![0xff; 6];
        ethernet.extend_from_slice(&US);
        ethernet.extend_from_slice(&[0x08, 0x00, 1]);
        assert_eq!(j.data_tx(&ethernet).unwrap()[1], 0x01, "not Protected");
        j.reply(f::Reply::Deauth { reason: 3 }, 3);
        assert_eq!(j.failure, Some("dropped by the AP"));
        assert_eq!(wmi_names(&mut j), ["vdev down", "peer delete", "vdev stop"], "no deauth back to an AP that left");
    }
}
