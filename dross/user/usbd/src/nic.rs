//! Which of a usbd run's Ethernet channels an adapter is served on. The graph gives a run up to two, `ethernet` and
//! `ethernet2` (netd's first and second link, each with its own addressing), and may say which adapters each takes:
//! `%ethernet-adapters=ax88179` and `%ethernet2-adapters=cdc-ecm`, say, so that a cable on an AX88179 is always the
//! first link and a CDC-ECM bridge the second, whatever order they arrive in. A channel without the value takes any
//! adapter. An adapter goes to the first channel that takes it and serves none; with none free it isn't driven.

/// The channels, in order: netd's links 1 and 2.
pub const CHANNELS: [&str; 2] = ["ethernet", "ethernet2"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ax88179,
    CdcEcm,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Ax88179, Kind::CdcEcm];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Ax88179 => "ax88179",
            Kind::CdcEcm => "cdc-ecm",
        }
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The adapters one channel takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accepts(u8);

impl Accepts {
    pub const ALL: Accepts = Accepts(0b11);

    /// `%NAME-adapters`: a comma-separated list of kinds, every kind when absent. A name that isn't a kind is
    /// returned to be reported; the channel takes only the kinds named right, so a typo never widens it.
    pub fn parse(value: Option<&str>) -> (Accepts, Option<&str>) {
        let Some(value) = value else { return (Accepts::ALL, None) };
        let (mut bits, mut unknown) = (0, None);
        for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            match Kind::ALL.iter().find(|k| k.name() == name) {
                Some(k) => bits |= k.bit(),
                None => unknown = unknown.or(Some(name)),
            }
        }
        (Accepts(bits), unknown)
    }

    pub fn takes(self, kind: Kind) -> bool {
        self.0 & kind.bit() != 0
    }

    /// The kinds it takes, for the log.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Kind::ALL.into_iter().filter(move |&k| self.takes(k)).map(Kind::name)
    }
}

/// The channel for a new adapter of `kind`: the first that takes it and serves none. Each item is a channel's
/// `Accepts` and whether it already serves an adapter (or has lost its client).
pub fn choose(channels: impl IntoIterator<Item = (Accepts, bool)>, kind: Kind) -> Option<usize> {
    channels.into_iter().position(|(accepts, busy)| !busy && accepts.takes(kind))
}

/// Restoring a private OETH channel requires the same adapter, not just a port connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub mac: [u8; 6],
    pub carrier: bool,
}

pub fn restored(old: Option<Session>, current: Option<Session>) -> bool {
    match (old, current) {
        (None, None) => true,
        (Some(old), Some(now)) => old.mac == now.mac && (!old.carrier || now.carrier),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_reconnect_requires_the_same_adapter_and_previously_up_carrier() {
        let up = Session {mac: [2, 3, 4, 5, 6, 7], carrier: true};
        let down = Session {carrier: false, ..up};
        assert!(restored(None, None) && restored(Some(up), Some(up)));
        assert!(restored(Some(down), Some(up)) && restored(Some(down), Some(down)));
        assert!(!restored(Some(up), Some(down)));
        assert!(!restored(Some(up), Some(Session {mac: [2, 3, 4, 5, 6, 8], ..up})));
        assert!(!restored(Some(up), None) && !restored(None, Some(up)));
    }

    #[test]
    fn absent_takes_every_kind_and_lists_parse() {
        assert_eq!(Accepts::parse(None), (Accepts::ALL, None));
        let (a, unknown) = Accepts::parse(Some("cdc-ecm"));
        assert!(a.takes(Kind::CdcEcm) && !a.takes(Kind::Ax88179) && unknown.is_none());
        let (a, _) = Accepts::parse(Some(" ax88179 , cdc-ecm "));
        assert_eq!(a, Accepts::ALL);
        assert_eq!(a.names().collect::<alloc::vec::Vec<_>>(), ["ax88179", "cdc-ecm"]);
    }

    #[test]
    fn a_typo_never_widens_a_channel() {
        let (a, unknown) = Accepts::parse(Some("ecm,ax88179"));
        assert_eq!(unknown, Some("ecm"));
        assert!(a.takes(Kind::Ax88179) && !a.takes(Kind::CdcEcm));
        let (a, unknown) = Accepts::parse(Some("ecm"));
        assert_eq!((a.takes(Kind::Ax88179), a.takes(Kind::CdcEcm), unknown), (false, false, Some("ecm")));
    }

    #[test]
    fn adapters_go_to_the_channel_named_for_them_in_either_order() {
        let cable = Accepts::parse(Some("ax88179")).0;
        let bridge = Accepts::parse(Some("cdc-ecm")).0;
        // The bridge first, then the cable: each still on its own link.
        assert_eq!(choose([(cable, false), (bridge, false)], Kind::CdcEcm), Some(1));
        assert_eq!(choose([(cable, false), (bridge, true)], Kind::Ax88179), Some(0));
        // A second bridge has nowhere to go.
        assert_eq!(choose([(cable, false), (bridge, true)], Kind::CdcEcm), None);
        // Unrestricted channels fill in order.
        assert_eq!(choose([(Accepts::ALL, false), (Accepts::ALL, false)], Kind::CdcEcm), Some(0));
        assert_eq!(choose([(Accepts::ALL, true), (Accepts::ALL, false)], Kind::Ax88179), Some(1));
        assert_eq!(choose([], Kind::Ax88179), None);
    }
}
