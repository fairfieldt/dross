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
    bss: Vec<Seen>,
    frames: u32,
    dropped: u32,
    malformed: u32,
    foreign: u32,
    started: bool,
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
    pub(super) fn new(ready: &wmi::Ready, service: &wmi::ServiceReady) -> Result<Self, Error> {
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
        let freqs: Vec<u16> = channels.iter().map(|c| c.freq).collect();
        commands.push_back(("start scan", wmi::command(s::cmd::START_SCAN, &s::start_passive_scan(VDEV, &freqs).map_err(|_| Error::InvalidArgs)?)));
        crate::println!(
            "wlan-scan: {} channels ({} at 2.4 GHz), passive, 5 GHz {}-{} MHz",
            freqs.len(),
            freqs.iter().filter(|f| **f < 3000).count(),
            service.channels[2],
            service.channels[3]
        );
        Ok(Self { commands, bss: Vec::new(), frames: 0, dropped: 0, malformed: 0, foreign: 0, started: false })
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
                match s::parse_bss(rx.frame) {
                    Ok(Some(b)) => {
                        let channel = b.ds_channel.map_or(rx.channel, u32::from);
                        let rssi = rx.rssi();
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
            _ => {}
        }
        Ok(false)
    }
    /// Strongest BSSes first, then the completion line.
    pub(super) fn report(&mut self, complete: bool, reason: u32, t: u64) {
        self.bss.sort_by(|a, b| b.rssi.cmp(&a.rssi));
        for b in self.bss.iter().take(PRINT_LIMIT) {
            crate::println!("wlan-bss: {} {} ch{} {}dBm", ssid_text(&b.ssid), mac_text(b.bssid), b.channel, b.rssi);
        }
        crate::println!(
            "wlan-scan: {} bss={} frames={} dropped={} malformed={} foreign={} reason={reason} t={t}ms",
            if complete { "complete" } else { "incomplete" },
            self.bss.len(),
            self.frames,
            self.dropped,
            self.malformed,
            self.foreign
        );
    }
}
