//! What each icon and panel shows, from what the services report. No service, no icon: every function here that
//! gives `None` means the icon is not drawn.
use alloc::string::String;
use dross_rt::protocol::network::Links;
use oscar_wifi_control::{Radio, Status};
pub use oscar_panels::wifi::{Joined, MAX_ROWS, Network, bars, connected, name, networks};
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

/// An IPv4 address as it's written.
pub fn dotted(address: [u8; 4]) -> String {
    alloc::format!("{}.{}.{}.{}", address[0], address[1], address[2], address[3])
}

/// Compact read-only modem report. Unknown registration and readings older than two
/// reporting intervals have no icon. A strong nearby tower alone is never service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cellular {
    NoService,
    Searching,
    Registered(Option<u8>),
}
pub const CELLULAR_ICON: u32 = 19;

pub fn cellular(bytes: &[u8], now: u64) -> Option<Cellular> {
    if bytes.len() != 14 || &bytes[..4] != b"NAS1" { return None }
    let at = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
    if now.checked_sub(at)? > 25_000_000_000 { return None }
    let bars = match bytes[13] as i8 {
        -125..=-100 => Some(1), -99..=-85 => Some(2), -84..=-70 => Some(3), -69..=-20 => Some(4),
        _ => None,
    };
    match bytes[12] {
        0 | 3 => Some(Cellular::NoService),
        1 => Some(Cellular::Registered(bars)),
        2 => Some(Cellular::Searching),
        _ => None,
    }
}

#[cfg(test)]
mod cellular_tests {
    use super::*;
    #[test]
    fn a_strong_tower_without_registration_is_no_service_and_stale_status_disappears() {
        let mut report = [0; 14];
        report[..4].copy_from_slice(b"NAS1");
        report[4..12].copy_from_slice(&9_u64.to_le_bytes());
        report[13] = (-60_i8) as u8;
        assert_eq!(cellular(&report, 12), Some(Cellular::NoService));
        report[12] = 1;
        assert_eq!(cellular(&report, 12), Some(Cellular::Registered(Some(4))));
        assert_eq!(cellular(&report, 26_000_000_000), None);
        assert_eq!(cellular(&report, 8), None);
    }
}
