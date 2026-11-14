//! What each icon and panel shows, from what the services report. No service, no icon: every function here that
//! gives `None` means the icon is not drawn.
use alloc::{string::String, vec::Vec};
use dross_rt::protocol::network::Links;
use oscar_wifi_control::{Bss, Link, Radio, Security, Ssid, Status, profile::ProfileId, wire::SavedNetwork};
use powerd::battery::{self, Snapshot};

/// The icons' numbers, which is their order from the left.
pub const WIRED_ICON: u32 = 10;
pub const WIFI_ICON: u32 = 20;
pub const VOLUME_ICON: u32 = 30;
/// Shown only while the camera is in use.
pub const CAMERA_ICON: u32 = 34;
/// Shown only while a microphone is in use.
pub const MICROPHONE_ICON: u32 = 36;
pub const BATTERY_ICON: u32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiGlyph {
    /// The radio is off.
    Off,
    /// On, and not connected: looking, or joining.
    Idle,
    /// Connected, with this many bars of four.
    Bars(u8),
}

/// Bars for a signal strength. A connection whose strength isn't known shows all four.
pub fn bars(dbm: Option<i16>) -> u8 {
    match dbm {
        None => 4,
        Some(dbm) if dbm >= -55 => 4,
        Some(dbm) if dbm >= -67 => 3,
        Some(dbm) if dbm >= -78 => 2,
        Some(_) => 1,
    }
}

pub fn connected(status: &Status) -> bool {
    status.radio == Radio::On && status.link == Link::Authorized
}

pub fn wifi_glyph(status: &Status) -> WifiGlyph {
    if status.radio == Radio::Off {
        WifiGlyph::Off
    } else if connected(status) {
        WifiGlyph::Bars(bars(status.signal_dbm))
    } else {
        WifiGlyph::Idle
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Charging,
    /// On the adapter, with the battery not charging: full, or held.
    PluggedIn,
    OnBattery,
    /// The battery's level is known and where its power comes from isn't.
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub power: Power,
}

/// The battery as of a reading that's still fresh at `now`. A reading without a level is no battery to show.
pub fn battery(snapshot: &Snapshot, now: u64) -> Option<Battery> {
    if !snapshot.usable(now) || snapshot.valid & battery::CAPACITY == 0 || snapshot.capacity_percent > 100 {
        return None;
    }
    let known = |bit: u32| (snapshot.valid & bit != 0).then_some(snapshot.flags & bit != 0);
    let adapter = match (known(battery::ADAPTER_ONLINE), known(battery::CHARGER_PRESENT)) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
    };
    let power = match (known(battery::SYSTEM_CHARGING), adapter) {
        (Some(true), _) => Power::Charging,
        (_, Some(true)) => Power::PluggedIn,
        (_, Some(false)) => Power::OnBattery,
        (_, None) => Power::Unknown,
    };
    Some(Battery { percent: snapshot.capacity_percent as u8, power })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wired {
    /// The link is up and has an address.
    pub up: bool,
    pub address: Option<[u8; 4]>,
}

/// The wired link, on a machine that has one attached.
pub fn wired(links: &Links) -> Option<Wired> {
    links[0].map(|link| Wired { up: link.up && link.address.is_some(), address: link.address.filter(|_| link.up) })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joined {
    No,
    /// The one being joined now.
    Joining,
    Yes,
}

/// A row of the network list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: Ssid,
    pub name: String,
    /// None for a saved network that the last scan didn't find.
    pub bars: Option<u8>,
    pub security: Security,
    pub saved: Option<ProfileId>,
    pub joined: Joined,
}
impl Network {
    /// Whether a join can be tried: one in range, of a kind this machine can join.
    pub fn joinable(&self) -> bool {
        self.bars.is_some() && matches!(self.security, Security::Open | Security::Wpa2PersonalCcmp)
    }
    /// Whether joining needs a password first.
    pub fn needs_password(&self) -> bool {
        self.saved.is_none() && self.security == Security::Wpa2PersonalCcmp
    }
}

pub const MAX_ROWS: usize = 64;

pub fn name(ssid: &Ssid) -> String {
    String::from_utf8_lossy(ssid.as_bytes()).into_owned()
}

/// The networks to list: the one in use first, then those in range from the strongest, then saved ones out of
/// range, which can still be forgotten. Access points of one name are one network, at its strongest. Networks
/// that hide their name aren't listed.
pub fn networks(scan: &[Bss], saved: &[SavedNetwork], status: &Status, joining: Option<Ssid>) -> Vec<Network> {
    let mut found: Vec<(i16, Network)> = Vec::new();
    let is_saved = |ssid: &Ssid| saved.iter().find(|s| s.ssid == *ssid);
    let joined = |ssid: &Ssid| {
        if connected(status) && status.ssid == *ssid {
            Joined::Yes
        } else if joining == Some(*ssid) {
            Joined::Joining
        } else {
            Joined::No
        }
    };
    for bss in scan.iter().filter(|bss| !bss.ssid.as_bytes().is_empty()) {
        if let Some((best, network)) = found.iter_mut().find(|(_, n)| n.ssid == bss.ssid) {
            if bss.signal_dbm > *best {
                *best = bss.signal_dbm;
                network.bars = Some(bars(Some(bss.signal_dbm)));
            }
            continue;
        }
        let profile = is_saved(&bss.ssid);
        found.push((
            bss.signal_dbm,
            Network {
                ssid: bss.ssid,
                name: name(&bss.ssid),
                bars: Some(bars(Some(bss.signal_dbm))),
                // A saved network is joined as it was saved.
                security: profile.map_or(bss.security, |p| p.security),
                saved: profile.map(|p| p.id),
                joined: joined(&bss.ssid),
            },
        ));
    }
    // The network in use is there even when the scan missed it.
    if connected(status) && !status.ssid.as_bytes().is_empty() && !found.iter().any(|(_, n)| n.ssid == status.ssid) {
        let profile = is_saved(&status.ssid);
        found.push((
            status.signal_dbm.unwrap_or(0),
            Network {
                ssid: status.ssid,
                name: name(&status.ssid),
                bars: Some(bars(status.signal_dbm)),
                security: profile.map_or(Security::Unknown, |p| p.security),
                saved: profile.map(|p| p.id),
                joined: Joined::Yes,
            },
        ));
    }
    found.sort_by(|(a, x), (b, y)| (y.joined == Joined::Yes).cmp(&(x.joined == Joined::Yes)).then(b.cmp(a)).then(x.name.cmp(&y.name)));
    let mut rows: Vec<Network> = found.into_iter().map(|(_, network)| network).collect();
    let mut away: Vec<Network> = saved
        .iter()
        .filter(|s| !rows.iter().any(|n| n.ssid == s.ssid))
        .map(|s| Network { ssid: s.ssid, name: name(&s.ssid), bars: None, security: s.security, saved: Some(s.id), joined: Joined::No })
        .collect();
    away.sort_by(|a, b| a.name.cmp(&b.name));
    rows.extend(away);
    rows.truncate(MAX_ROWS);
    rows
}

/// An IPv4 address as it's written.
pub fn dotted(address: [u8; 4]) -> String {
    alloc::format!("{}.{}.{}.{}", address[0], address[1], address[2], address[3])
}
