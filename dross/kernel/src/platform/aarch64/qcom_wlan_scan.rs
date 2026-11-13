// SPDX-License-Identifier: GPL-2.0-only
//! One passive scan after WMI ready, in ath10k order (Linux v6.12 mac.c):
//! ath10k_regd_update (channel list, then pdev regdomain), STA vdev create, then
//! ath10k_hw_scan's start scan for a request without SSIDs (passive), with
//! beacons and probe responses from WMI management-rx events until the scan
//! completes. Nothing here associates or transmits data.
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use dross_abi::Error;
use wcn3990::{ath_regd, wmi, wmi_scan as s};

/// ath10k picks the first free vdev, 0, for the first interface.
const VDEV: u32 = 0;
/// Console lines kept for results; strongest first.
const PRINT_LIMIT: usize = 20;
const BSS_LIMIT: usize = 64;

struct Seen {
    bssid: [u8; 6],
    ssid: Vec<u8>,
    channel: u32,
    rssi: i32,
}
pub(super) struct Scan {
    pub(super) commands: VecDeque<(&'static str, Vec<u8>)>,
    /// Our address (vdev create) and the network to join, if the build names one.
    pub(super) mac: [u8; 6],
    target_ssid: Option<Vec<u8>>,
    pub(super) target: Option<super::assoc::Target>,
    bss: Vec<Seen>,
    frames: u32,
    dropped: u32,
    malformed: u32,
    foreign: u32,
    started: bool,
    reported: bool,
    htt_frames: u32,
    current_freq: u32,
    /// Per band (2.4, 5 GHz): WMI_TLV_CHAN_INFO_EVENTID count, noise floor
    /// range, largest rx frame, rx-clear and cycle counters.
    chan: [Band; 2],
}
#[derive(Clone, Copy, Default)]
struct Band {
    events: u32,
    nf_min: i32,
    nf_max: i32,
    rx_frames: u32,
    rx_clear: u32,
    cycles: u32,
}
fn mac_text(m: [u8; 6]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}
fn ssid_text(ssid: &[u8]) -> String {
    if ssid.iter().all(|b| *b == 0) {
        return String::from("<hidden>");
    }
    ssid.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect()
}
impl Scan {
    /// MAC, regulatory pair, channel plan and the command queue.
    pub(super) fn new(ready: &wmi::Ready, service: &wmi::ServiceReady, target_ssid: Option<Vec<u8>>) -> Result<Self, Error> {
        // ath10k uses the DT/nvmem address (device_get_mac_address) and else the
        // firmware's. The stock qcom,icnss node has none and this firmware
        // reports zero, so a locally administered unicast address per boot.
        let mac = if ready.mac == [0; 6] {
            let mut m = [0u8; 6];
            crate::random::fill(&mut m).map_err(|e| {
                crate::println!("wlan-mac: no entropy {e:?}");
                e
            })?;
            m[0] = (m[0] & !0x01) | 0x02;
            crate::println!("wlan-mac: {} (random per boot; none from firmware or DT)", mac_text(m));
            m
        } else {
            crate::println!("wlan-mac: {} (firmware)", mac_text(ready.mac));
            ready.mac
        };
        let channels = s::world_channels(service.channels[2], service.channels[3]);
        let mut commands = VecDeque::new();
        commands.push_back(("channel list", wmi::command(s::cmd::SCAN_CHAN_LIST, &s::channel_list(&channels).map_err(|_| Error::InvalidArgs)?)));
        match ath_regd::init(service.eeprom_rd as u16) {
            Ok(pair) => {
                crate::println!(
                    "wlan-reg: eeprom_rd={:#x} regdomain={:#x} ctl={:#x}/{:#x} alpha2={} world={}",
                    service.eeprom_rd,
                    pair.reg_domain,
                    pair.ctl_2ghz,
                    pair.ctl_5ghz,
                    String::from_utf8_lossy(&pair.alpha2),
                    pair.world
                );
                commands.push_back(("regdomain", wmi::command(s::cmd::PDEV_SET_REGDOMAIN, &s::set_regdomain(&pair))));
            }
            // ath_regd_init fails and ath10k refuses to register; send no domain.
            Err(_) => crate::println!("wlan-reg: eeprom_rd={:#x} not in the ath tables; no regdomain sent", service.eeprom_rd),
        }
        commands.push_back(("vdev create", wmi::command(s::cmd::VDEV_CREATE, &s::vdev_create(VDEV, s::VDEV_TYPE_STA, 0, mac))));
        // ath10k_start's pdev parameters precede ath10k_regd_update; their
        // individual sends are counted, not printed.
        let mut params = VecDeque::new();
        for (_, id, value) in s::start_params(service) {
            params.push_back(("param", wmi::command(s::PDEV_SET_PARAM_CMDID, &s::pdev_set_param(id, value))));
        }
        params.append(&mut commands);
        let mut commands = params;
        let freqs: Vec<u16> = channels.iter().map(|c| c.freq).collect();
        commands.push_back(("start scan", wmi::command(s::cmd::START_SCAN, &s::start_passive_scan(VDEV, &freqs).map_err(|_| Error::InvalidArgs)?)));
        crate::println!(
            "wlan-scan: {} channels ({} at 2.4 GHz), passive, 5 GHz {}-{} MHz",
            freqs.len(),
            freqs.iter().filter(|f| **f < 3000).count(),
            service.channels[2],
            service.channels[3]
        );
        Ok(Self {
            commands,
            mac,
            target_ssid,
            target: None,
            bss: Vec::new(),
            frames: 0,
            dropped: 0,
            malformed: 0,
            foreign: 0,
            started: false,
            reported: false,
            htt_frames: 0,
            current_freq: 0,
            chan: [Band::default(); 2],
        })
    }
    pub(super) fn has_target_ssid(&self) -> bool {
        self.target_ssid.is_some()
    }
    pub(super) fn found(&self) -> usize {
        self.bss.len()
    }
    pub(super) fn reported(&self) -> bool {
        self.reported
    }
    /// A WMI event during the scan; true once the scan completed.
    pub(super) fn event(&mut self, id: u32, body: &[u8], t: u64) -> Result<bool, Error> {
        match id {
            s::event::SCAN => {
                let e = s::parse_scan_event(body).map_err(|_| Error::InvalidArgs)?;
                if e.kind & s::scan_event::STARTED != 0 && !self.started {
                    self.started = true;
                    crate::println!("wlan-scan: started t={t}ms");
                }
                if e.kind & s::scan_event::FOREIGN_CHANNEL != 0 {
                    self.foreign += 1;
                    self.current_freq = e.freq;
                }
                if e.kind & s::scan_event::START_FAILED != 0 {
                    crate::println!("wlan-scan: start failed reason={}", e.reason);
                    return Err(Error::NotSupported);
                }
                if e.kind & s::scan_event::COMPLETED != 0 {
                    self.report(true, e.reason, t);
                    return Ok(true);
                }
            }
            s::CHAN_INFO_EVENTID => {
                let Ok(c) = s::parse_chan_info(body) else {
                    self.malformed += 1;
                    return Ok(false);
                };
                let b = &mut self.chan[usize::from(c.freq > 3000)];
                if b.events == 0 || c.noise_floor < b.nf_min {
                    b.nf_min = c.noise_floor;
                }
                if b.events == 0 || c.noise_floor > b.nf_max {
                    b.nf_max = c.noise_floor;
                }
                b.events += 1;
                b.rx_frames = b.rx_frames.max(c.rx_frames);
                b.rx_clear = b.rx_clear.max(c.rx_clear);
                b.cycles = b.cycles.max(c.cycles);
            }
            s::event::MGMT_RX => {
                self.frames += 1;
                let Ok(rx) = s::parse_mgmt_rx(body) else {
                    self.malformed += 1;
                    return Ok(false);
                };
                if rx.dropped() {
                    self.dropped += 1;
                    return Ok(false);
                }
                let (frame, channel, rssi) = (rx.frame, rx.channel, rx.rssi());
                self.add(frame, channel, rssi);
            }
            _ => {}
        }
        Ok(false)
    }
    fn add(&mut self, frame: &[u8], channel: u32, rssi: i32) {
        match s::parse_bss(frame) {
            Ok(Some(b)) => {
                let channel = b.ds_channel.map_or(channel, u32::from);
                if self.target_ssid.as_deref().is_some_and(|t| t == b.ssid.as_slice())
                    && self.target.as_ref().is_none_or(|x| rssi > x.rssi)
                    && let Ok(Some(beacon)) = wcn3990::ieee80211::parse_beacon(frame)
                {
                    self.target = Some(super::assoc::Target { channel, rssi, beacon });
                }
                if let Some(old) = self.bss.iter_mut().find(|x| x.bssid == b.bssid) {
                    if rssi > old.rssi {
                        old.rssi = rssi;
                    }
                } else if self.bss.len() < BSS_LIMIT {
                    self.bss.push(Seen { bssid: b.bssid, ssid: b.ssid, channel, rssi });
                }
            }
            Ok(None) => {}
            Err(_) => self.malformed += 1,
        }
    }
    /// One 802.11 frame from the HTT RX ring (in-order indication): RSSI is
    /// rx_ppdu_start.rssi_comb over the noise floor, as ath10k reports it.
    pub(super) fn htt_frame(&mut self, frame: &[u8], rssi_comb: u8) {
        self.htt_frames += 1;
        let rssi = s::NOISE_FLOOR + i32::from(rssi_comb);
        self.add(frame, s::frequency_channel(self.current_freq as u16).into(), rssi);
    }
    /// Strongest BSSes first, then the completion line.
    pub(super) fn report(&mut self, complete: bool, reason: u32, t: u64) {
        self.reported = true;
        for (name, b) in ["2g", "5g"].iter().zip(self.chan) {
            if b.events != 0 {
                crate::println!(
                    "wlan-chan: {name} info={} nf={}..{} rx_frames<={} rx_clear<={} cycles<={}",
                    b.events,
                    b.nf_min,
                    b.nf_max,
                    b.rx_frames,
                    b.rx_clear,
                    b.cycles
                );
            }
        }
        self.bss.sort_by(|a, b| b.rssi.cmp(&a.rssi));
        for b in self.bss.iter().take(PRINT_LIMIT) {
            crate::println!("wlan-bss: {} {} ch{} {}dBm", ssid_text(&b.ssid), mac_text(b.bssid), b.channel, b.rssi);
        }
        crate::println!(
            "wlan-scan: {} bss={} wmi-frames={} htt-frames={} dropped={} malformed={} foreign={} reason={reason} t={t}ms",
            if complete { "complete" } else { "incomplete" },
            self.bss.len(),
            self.frames,
            self.htt_frames,
            self.dropped,
            self.malformed,
            self.foreign
        );
    }
}
