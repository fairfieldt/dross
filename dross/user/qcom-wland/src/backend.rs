//! `wifi/control` over WCN3990: what Settings, the tray, the `wifi` command and automatic joining see.
//!
//! The radio exists once WLFW has WLAN in mission mode and the copy engines are up; until then the backend says
//! Unavailable. "Radio off" stops scanning and joining and leaves the network; the WLAN firmware itself stays in
//! mission mode (it can only be started once per boot).
use alloc::vec::Vec;
use oscar_wifi_control::{
    BackendKind, Bss, Description, Error, Link, Radio as RadioState, Readiness, Result, ScanPage, ScanRequest, ScanState,
    Security, Ssid, Status, capability,
    fake::Snapshot,
    profile::{Profile, ProfileId, Secret},
    service::Backend,
};
use wcn3990::{
    copy_engine::Registers,
    radio::{Dma, Radio, Stage},
    station::{self, Protection, Seen},
};

pub struct Wlan<R: Registers, D: Dma> {
    pub radio: Option<Radio<R, D>>,
    /// The user's radio switch.
    pub enabled: bool,
    /// Set by an explicit Disconnect: no automatic joining until the next Join.
    pub held: bool,
    /// The saved network of the current join, while there is one.
    pub joined: Option<ProfileId>,
    /// A join asked for while the previous link was still leaving.
    pub pending: Option<ProfileId>,
    pub snapshot: Snapshot,
    /// The generation a running scan will complete as.
    pub scanning: Option<u64>,
}

impl<R: Registers, D: Dma> Default for Wlan<R, D> {
    fn default() -> Self {
        Self { radio: None, enabled: true, held: false, joined: None, pending: None, snapshot: Snapshot::default(), scanning: None }
    }
}

/// How a scan result shows in the control API.
pub fn bss(seen: &Seen) -> Bss {
    Bss {
        bssid: seen.bssid,
        ssid: Ssid::new(&seen.ssid[..seen.ssid.len().min(32)]).unwrap_or(Ssid::new(b"").unwrap()),
        frequency_mhz: seen.frequency(),
        signal_dbm: seen.rssi.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
        security: match seen.protection {
            Protection::Open => Security::Open,
            Protection::Wpa2Psk => Security::Wpa2PersonalCcmp,
            Protection::Other => Security::OtherProtected,
        },
    }
}

/// The strongest BSS of `profile`'s network that this station can join with what the profile holds.
pub fn target<'a>(results: &'a [Seen], profile: &Profile) -> Option<&'a Seen> {
    let wanted = if profile.secret().is_some() { Protection::Wpa2Psk } else { Protection::Open };
    results
        .iter()
        .filter(|s| s.ssid == profile.ssid().as_bytes() && s.protection == wanted && s.beacon.is_some())
        .max_by_key(|s| s.rssi)
}

/// The PMK for a profile's network: derived from its passphrase (IEEE 802.11 J.4) when the join starts, never kept.
pub fn pmk(profile: &Profile) -> Option<[u8; 32]> {
    match profile.secret()? {
        Secret::Passphrase(p) => Some(wcn3990::wpa::psk_pmk(p, profile.ssid().as_bytes())),
        Secret::Pmk(k) => Some(*k),
    }
}

impl<R: Registers, D: Dma> Wlan<R, D> {
    fn ready(&self) -> Option<&Radio<R, D>> {
        self.radio.as_ref().filter(|r| r.stage() == Stage::Ready)
    }
    fn ready_mut(&mut self) -> Option<&mut Radio<R, D>> {
        self.radio.as_mut().filter(|r| r.stage() == Stage::Ready)
    }
    /// After a radio poll: a finished scan becomes the snapshot; a join that ended clears `joined`.
    pub fn follow(&mut self) {
        let Some(radio) = self.radio.as_ref() else { return };
        if let Some(generation) = self.scanning
            && !radio.scanning()
        {
            if !radio.scan_failed() && self.snapshot.generation + 1 == generation {
                let entries: Vec<Bss> = radio.scan_results().iter().map(bss).collect();
                self.snapshot.replace(entries);
            }
            self.scanning = None;
        }
        if radio.link().is_none() {
            self.joined = None;
        }
    }
    /// Start a join now, the radio being free: `profile` is the saved network `id`.
    pub fn start_join(&mut self, id: ProfileId, profile: &Profile, now: u64) -> Result<()> {
        let radio = self.ready_mut().ok_or(Error::Unavailable)?;
        let seen = target(radio.scan_results(), profile).cloned().ok_or(Error::Unavailable)?;
        radio.join(seen, pmk(profile), now).map_err(|_| Error::BadState)?;
        self.joined = Some(id);
        self.pending = None;
        Ok(())
    }
}

impl<R: Registers, D: Dma> Backend for Wlan<R, D> {
    fn describe(&self) -> Description {
        Description {
            backend: BackendKind::QualcommWcn3990,
            readiness: if self.ready().is_some() { Readiness::Ready } else { Readiness::Unavailable },
            operations: capability::ALL,
            security: capability::OPEN | capability::WPA2_PERSONAL_CCMP,
        }
    }
    fn status(&mut self, _now_ns: u64) -> Result<Status> {
        let radio = if self.radio.is_none() {
            RadioState::Unknown
        } else if self.enabled {
            RadioState::On
        } else {
            RadioState::Off
        };
        let link = self.radio.as_ref().and_then(|r| r.link());
        let (state, seen) = match link {
            Some((seen, station::Link::Associating)) => (Link::Associating, Some(seen)),
            Some((seen, station::Link::Authenticating)) => (Link::Authenticating, Some(seen)),
            Some((seen, station::Link::Up)) if radio == RadioState::On => (Link::Authorized, Some(seen)),
            _ => (Link::Down, None),
        };
        let scan = if self.scanning.is_some() {
            ScanState::Running
        } else if self.snapshot.generation == 0 {
            ScanState::Idle
        } else {
            ScanState::Complete
        };
        let b = seen.map(bss);
        Ok(Status {
            radio,
            link: state,
            profile: seen.and(self.joined),
            bssid: b.as_ref().map(|b| b.bssid),
            ssid: b.as_ref().map_or(Ssid::new(b"").unwrap(), |b| b.ssid),
            frequency_mhz: b.as_ref().map(|b| b.frequency_mhz),
            signal_dbm: b.as_ref().map(|b| b.signal_dbm),
            scan_generation: self.snapshot.generation,
            scan,
        })
    }
    fn scan(&mut self, request: ScanRequest, now_ns: u64) -> Result<ScanPage> {
        if !self.enabled {
            return Err(Error::BadState);
        }
        let running = |generation| ScanPage { generation, state: ScanState::Running, next_cursor: None, entries: Vec::new() };
        if request.generation == 0 {
            if let Some(generation) = self.scanning {
                return Ok(running(generation));
            }
            let radio = self.ready_mut().ok_or(Error::Unavailable)?;
            // While joined the radio stays on its channel: the last snapshot stands.
            if radio.scan(now_ns).map_err(|_| Error::Unavailable)? {
                let generation = self.snapshot.generation + 1;
                self.scanning = Some(generation);
                return Ok(running(generation));
            }
            return self.snapshot.page(request);
        }
        if self.scanning == Some(request.generation) {
            return Ok(running(request.generation));
        }
        self.snapshot.page(request)
    }
    fn join(&mut self, id: ProfileId, profile: &Profile, now_ns: u64) -> Result<Status> {
        if !self.enabled {
            return Err(Error::BadState);
        }
        self.held = false;
        let joined = self.joined;
        let radio = self.ready_mut().ok_or(Error::Unavailable)?;
        match radio.link() {
            Some(_) if joined == Some(id) => {}
            Some(_) => {
                // Leave first; the owner's loop starts this join once the link is down.
                radio.leave(now_ns);
                self.pending = Some(id);
            }
            None => self.start_join(id, profile, now_ns)?,
        }
        self.status(now_ns)
    }
    fn disconnect(&mut self, now_ns: u64) -> Result<Status> {
        self.held = true;
        self.pending = None;
        if let Some(radio) = self.radio.as_mut() {
            radio.leave(now_ns);
        }
        self.status(now_ns)
    }
    fn set_radio(&mut self, enabled: bool, now_ns: u64) -> Result<Status> {
        self.enabled = enabled;
        self.pending = None;
        if !enabled && let Some(radio) = self.radio.as_mut() {
            radio.leave(now_ns);
        }
        self.status(now_ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wcn3990::ieee80211 as f;

    fn seen(ssid: &[u8], rssi: i32, protection: Protection) -> Seen {
        let elements = f::Elements { ssid: Some(ssid.to_vec()), ..Default::default() };
        let beacon = f::Beacon { bssid: [2, 0, 0, 0, 0, rssi as u8], beacon_interval: 100, capability: 1, elements };
        Seen { bssid: [2, 0, 0, 0, 0, rssi as u8], ssid: ssid.to_vec(), channel: 36, rssi, protection, beacon: Some(beacon) }
    }

    #[test]
    fn a_profile_joins_the_strongest_bss_its_key_fits() {
        let results = [
            seen(b"home", -70, Protection::Wpa2Psk),
            seen(b"home", -40, Protection::Wpa2Psk),
            seen(b"home", -30, Protection::Open),
            seen(b"cafe", -20, Protection::Open),
        ];
        let home = Profile::wpa2_personal(b"home", None, Secret::Passphrase(b"correct horse")).unwrap();
        assert_eq!(target(&results, &home).unwrap().rssi, -40);
        let cafe = Profile::open(b"cafe", None).unwrap();
        assert_eq!(target(&results, &cafe).unwrap().rssi, -20);
        assert!(target(&results, &Profile::open(b"elsewhere", None).unwrap()).is_none());
    }

    #[test]
    fn scan_results_show_as_the_control_api_reports_them() {
        let b = bss(&seen(b"home", -55, Protection::Wpa2Psk));
        assert_eq!((b.frequency_mhz, b.signal_dbm, b.security), (5180, -55, Security::Wpa2PersonalCcmp));
        assert_eq!(bss(&seen(b"x", -60, Protection::Other)).security, Security::OtherProtected);
    }

    #[test]
    fn the_pmk_comes_from_the_passphrase_at_join_time() {
        // IEEE 802.11-2020 J.4's first test vector.
        let p = Profile::wpa2_personal(b"IEEE", None, Secret::Passphrase(b"password")).unwrap();
        assert_eq!(pmk(&p).unwrap()[..4], [0xf4, 0x2c, 0x6f, 0xc5]);
        assert_eq!(pmk(&Profile::open(b"cafe", None).unwrap()), None);
    }
}
