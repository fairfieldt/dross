//! Scan paging shared by backends, and a fake backend for VMs and tests:
//! fixed networks, joins of saved networks succeed, radio can be turned off.
use crate::{
    Bss, BackendKind, Description, Error, Link, MAX_SCAN_ENTRIES, MAX_SCAN_PAGE, Radio, Readiness, Result,
    ScanPage, ScanRequest, ScanState, Security, Ssid, Status, capability,
    profile::{Profile, ProfileId},
    service::Backend,
};
use alloc::vec::Vec;

/// The latest completed scan, read page by page.
#[derive(Default)]
pub struct Snapshot {
    pub generation: u64,
    pub entries: Vec<Bss>,
}
impl Snapshot {
    /// Replace the snapshot with new results, strongest first.
    pub fn replace(&mut self, mut entries: Vec<Bss>) -> u64 {
        entries.sort_by(|a, b| b.signal_dbm.cmp(&a.signal_dbm));
        entries.truncate(MAX_SCAN_ENTRIES);
        self.generation += 1;
        self.entries = entries;
        self.generation
    }
    pub fn page(&self, request: ScanRequest) -> Result<ScanPage> {
        let generation = if request.generation == 0 { self.generation } else { request.generation };
        if generation == 0 || generation != self.generation {
            return Err(Error::BadState);
        }
        let start = request.cursor as usize;
        let end = (start + MAX_SCAN_PAGE).min(self.entries.len());
        Ok(ScanPage {
            generation,
            state: ScanState::Complete,
            next_cursor: (end < self.entries.len()).then_some(end as u16),
            entries: self.entries.get(start..end).unwrap_or(&[]).to_vec(),
        })
    }
}

pub struct Fake {
    radio: bool,
    joined: Option<(ProfileId, usize)>,
    networks: Vec<Bss>,
    snapshot: Snapshot,
}
impl Default for Fake {
    fn default() -> Self {
        let bss = |last: u8, ssid: &[u8], mhz: u16, dbm: i16, security: Security| Bss {
            bssid: [0x02, 0, 0, 0, 0, last],
            ssid: Ssid::new(ssid).unwrap(),
            frequency_mhz: mhz,
            signal_dbm: dbm,
            security,
        };
        Self {
            radio: true,
            joined: None,
            networks: alloc::vec![
                bss(1, b"Home", 5240, -45, Security::Wpa2PersonalCcmp),
                bss(2, b"Cafe", 2437, -67, Security::Open),
                bss(3, b"Neighbour", 2412, -82, Security::Wpa2PersonalCcmp),
            ],
            snapshot: Snapshot::default(),
        }
    }
}
impl Backend for Fake {
    fn describe(&self) -> Description {
        Description {
            backend: BackendKind::AppleBrcmfmac,
            readiness: Readiness::Ready,
            operations: capability::ALL,
            security: capability::OPEN | capability::WPA2_PERSONAL_CCMP,
        }
    }
    fn status(&mut self, _now_ns: u64) -> Result<Status> {
        let joined = self.joined.map(|(id, i)| (id, &self.networks[i]));
        Ok(Status {
            radio: if self.radio { Radio::On } else { Radio::Off },
            link: if joined.is_some() { Link::Authorized } else { Link::Down },
            profile: joined.map(|(id, _)| id),
            bssid: joined.map(|(_, b)| b.bssid),
            ssid: joined.map(|(_, b)| b.ssid).unwrap_or(Ssid::new(b"").unwrap()),
            frequency_mhz: joined.map(|(_, b)| b.frequency_mhz),
            signal_dbm: joined.map(|(_, b)| b.signal_dbm),
            scan_generation: self.snapshot.generation,
            scan: if self.snapshot.generation == 0 { ScanState::Idle } else { ScanState::Complete },
        })
    }
    fn scan(&mut self, request: ScanRequest, _now_ns: u64) -> Result<ScanPage> {
        if !self.radio {
            return Err(Error::BadState);
        }
        if request.generation == 0 {
            self.snapshot.replace(self.networks.clone());
        }
        self.snapshot.page(request)
    }
    fn join(&mut self, id: ProfileId, profile: &Profile, now_ns: u64) -> Result<Status> {
        if !self.radio {
            return Err(Error::BadState);
        }
        let i = self
            .networks
            .iter()
            .position(|b| b.ssid == profile.ssid() && b.security == profile.security())
            .ok_or(Error::Unavailable)?;
        self.joined = Some((id, i));
        self.status(now_ns)
    }
    fn disconnect(&mut self, now_ns: u64) -> Result<Status> {
        self.joined = None;
        self.status(now_ns)
    }
    fn set_radio(&mut self, enabled: bool, now_ns: u64) -> Result<Status> {
        self.radio = enabled;
        if !enabled {
            self.joined = None;
        }
        self.status(now_ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{service::{Authority, Controller}, wire::{NetworkRequest, Reply, Request}};
    #[test]
    fn save_join_list_forget_through_the_controller() {
        let mut c = Controller::new(Fake::default());
        let m = Authority::ManageProfilesAndRadio;
        let Ok(Reply::Scan(page)) = c.handle(m, Request::Scan(ScanRequest { generation: 0, cursor: 0 }), 0) else { panic!() };
        assert_eq!(page.entries.len(), 3);
        assert_eq!(page.entries[0].ssid.as_bytes(), b"Home");
        let save = NetworkRequest::new(Security::Wpa2PersonalCcmp, b"Home", b"password1").unwrap();
        let Ok(Reply::Saved(id)) = c.handle(m, Request::SaveNetwork(save), 0) else { panic!() };
        let Ok(Reply::Status(s)) = c.handle(m, Request::Join(id), 0) else { panic!() };
        assert_eq!(s.link, Link::Authorized);
        assert_eq!(s.signal_dbm, Some(-45));
        let Ok(Reply::Networks(list)) = c.handle(Authority::ObserveAndScan, Request::ListNetworks, 0) else { panic!() };
        assert_eq!(list.len(), 1);
        // The joined network can't be forgotten; disconnect first.
        assert_eq!(c.handle(m, Request::ForgetNetwork(id), 0), Err(Error::BadState));
        c.handle(m, Request::Disconnect, 0).unwrap();
        assert_eq!(c.handle(m, Request::ForgetNetwork(id), 0), Ok(Reply::Forgotten));
        // Observers cannot save.
        let save = NetworkRequest::new(Security::Open, b"Cafe", b"").unwrap();
        assert_eq!(c.handle(Authority::ObserveAndScan, Request::SaveNetwork(save), 0), Err(Error::Denied));
        let Ok(Reply::Status(s)) = c.handle(m, Request::SetRadio(false), 0) else { panic!() };
        assert_eq!(s.radio, Radio::Off);
    }
}
