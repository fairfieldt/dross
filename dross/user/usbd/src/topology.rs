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

#[cfg(test)]
mod tests {
    use super::*;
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
