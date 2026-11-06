//! xHCI route strings and USB 2 transaction-translator ancestry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path {
    pub root: u8,
    pub route: u32,
    pub depth: u8,
    pub tt_slot: u8,
    pub tt_port: u8,
}

impl Path {
    pub fn root(port: u8) -> Option<Self> {
        if port == 0 {
            return None;
        }
        Some(Self {
            root: port,
            route: 0,
            depth: 0,
            tt_slot: 0,
            tt_port: 0,
        })
    }
    pub fn child(self, hub_slot: u8, hub_speed: u32, port: u8, speed: u32) -> Option<Self> {
        if port == 0 || hub_slot == 0 || self.depth >= 5 {
            return None;
        }
        let (tt_slot, tt_port) = if speed <= 2 {
            if hub_speed == 3 {
                (hub_slot, port)
            } else {
                (self.tt_slot, self.tt_port)
            }
        } else {
            (0, 0)
        };
        Some(Self {
            root: self.root,
            route: self.route | (port.min(15) as u32) << (self.depth * 4),
            depth: self.depth + 1,
            tt_slot,
            tt_port,
        })
    }
    pub fn slot0(self, speed: u32, entries: u8) -> u32 {
        self.route | speed << 20 | (entries as u32) << 27
    }
    pub fn slot1(self) -> u32 {
        (self.root as u32) << 16
    }
    pub fn slot2(self) -> u32 {
        self.tt_slot as u32 | (self.tt_port as u32) << 8
    }
}

/// What a port's state asks of the driver: `present` is a device we hold there, `changed` the connect change bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortPlan {
    pub remove: bool,
    pub attach: bool,
}

pub fn port_plan(present: bool, connected: bool, changed: bool) -> PortPlan {
    PortPlan { remove: present && (!connected || changed), attach: connected && changed }
}

/// A hub's status change endpoint in its configuration descriptor: (number, max packet size, interval).
pub fn hub_status_endpoint(cfg: &[u8]) -> Option<(u8, u16, u8)> {
    let mut i = 0;
    while i + 2 <= cfg.len() && cfg[i] >= 2 {
        if cfg[i + 1] == 5 && i + 7 <= cfg.len() && cfg[i + 2] & 0x80 != 0 && cfg[i + 3] & 3 == 3 {
            return Some((cfg[i + 2] & 0xf, u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) & 0x7ff, cfg[i + 6]));
        }
        i += cfg[i] as usize;
    }
    None
}

/// The ports a hub's change bitmap names (bit 0 is the hub itself).
pub fn changed_ports(bitmap: &[u8], ports: u8) -> impl Iterator<Item = u8> + '_ {
    (1..=ports).filter(move |&p| bitmap.get(p as usize / 8).is_some_and(|b| b >> (p % 8) & 1 != 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_plan_follows_connection() {
        let plan = |remove, attach| PortPlan { remove, attach };
        // Unplugged, plugged in, and replugged faster than the driver looked.
        assert_eq!(port_plan(true, false, true), plan(true, false));
        assert_eq!(port_plan(false, true, true), plan(false, true));
        assert_eq!(port_plan(true, true, true), plan(true, true));
        // Power-off shows no change bit on some hubs, and reset changes aren't connect changes.
        assert_eq!(port_plan(true, false, false), plan(true, false));
        assert_eq!(port_plan(true, true, false), plan(false, false));
        assert_eq!(port_plan(false, true, false), plan(false, false));
        assert_eq!(port_plan(false, false, true), plan(false, false));
    }
    #[test]
    fn hub_endpoint_skips_other_descriptors() {
        // Configuration, interface, then an endpoint OUT that doesn't qualify and the status endpoint.
        let cfg = [9, 2, 32, 0, 1, 1, 0, 0xe0, 0, 9, 4, 0, 0, 2, 9, 0, 0, 0,
            7, 5, 0x02, 2, 0, 2, 0, 7, 5, 0x81, 3, 1, 0, 12];
        assert_eq!(hub_status_endpoint(&cfg), Some((1, 1, 12)));
        assert_eq!(hub_status_endpoint(&cfg[..25]), None);
    }
    #[test]
    fn change_bitmap_names_ports() {
        assert_eq!(changed_ports(&[0b0001_0011], 7).collect::<alloc::vec::Vec<_>>(), [1, 4]);
        assert_eq!(changed_ports(&[0, 0b10], 15).collect::<alloc::vec::Vec<_>>(), [9]);
        // Short report; ports it doesn't reach haven't changed.
        assert_eq!(changed_ports(&[0], 15).count(), 0);
    }
    #[test]
    fn nested_routes_and_depth_limit() {
        let mut path = Path::root(7).unwrap();
        for (i, port) in [2, 4, 1, 3, 20].into_iter().enumerate() {
            path = path.child(i as u8 + 1, 4, port, 4).unwrap();
        }
        assert_eq!(path.route, 0xf3142);
        assert_eq!(path.root, 7);
        assert!(path.child(6, 4, 1, 4).is_none());
        assert!(Path::root(0).is_none());
    }
    #[test]
    fn full_speed_hub_retains_high_speed_translator_ancestor() {
        let hs = Path::root(2).unwrap();
        let fs_hub = hs.child(9, 3, 4, 1).unwrap();
        let keyboard = fs_hub.child(10, 1, 3, 2).unwrap();
        assert_eq!(
            (keyboard.route, keyboard.tt_slot, keyboard.tt_port),
            (0x34, 9, 4)
        );
        assert_eq!(keyboard.slot2(), 9 | 4 << 8);
        assert_eq!(keyboard.slot1(), 2 << 16);
        let hs_child = hs.child(9, 3, 1, 3).unwrap();
        assert_eq!(hs_child.slot2(), 0);
    }
}
