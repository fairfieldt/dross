// SPDX-License-Identifier: GPL-2.0-or-later
//! What a stopping Wi-Fi owner leaves the next run (DRIVER-RESTART.md): the
//! chip is powered off; the SoC side (link pages, BAR windows, the MSI
//! resource, the PCIe DMA domain and its one region) is handed over, because
//! the cold path runs once per boot and the domain cannot be created again.
//! The next run powers the chip on as after radio off. The loader's MAC and
//! calibration, which came in the one-shot link capsule, travel along.
use alloc::vec::Vec;

/// Handles, in this order.
pub const HANDLES: [&str; 11] =
    ["port", "phy", "root", "wifi", "bt", "bar0", "bar0rw", "tcm", "wifi-irq", "dma-domain", "dma-memory"];
/// Then, if Bluetooth was running, its DMA region: the retained domain maps it too, so the next run lends
/// the same region to the Bluetooth process, which still holds it.
pub const BLUETOOTH: &str = "bt-dma-memory";
/// Whether a handoff of this many handles is complete.
pub fn handle_count(handles: usize) -> bool {
    handles == HANDLES.len() || handles == HANDLES.len() + 1
}
pub const BYTES: usize = 32;
/// The device tree's calibration blob is at most this long (pcie_link.rs).
pub const MAX_CAL: usize = 8192;
const MAGIC: &[u8; 8] = b"DWIFIHO1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// The RID2SID slot holding the Wi-Fi route.
    pub slot: u8,
    /// Whether the function's MSI was routed (the next run binds the MSI again).
    pub msi: bool,
    /// Whether the chip was powered off cleanly; if not, the next run must not trust the link.
    pub off: bool,
    /// Root port COMMAND, bus numbers, memory and prefetch windows before power-off.
    pub root: [u32; 4],
}

impl State {
    pub fn encode(&self) -> [u8; BYTES] {
        let mut b = [0u8; BYTES];
        b[..8].copy_from_slice(MAGIC);
        b[8] = self.slot;
        b[9] = self.msi as u8;
        b[10] = self.off as u8;
        for (i, word) in self.root.iter().enumerate() {
            b[16 + i * 4..20 + i * 4].copy_from_slice(&word.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Option<Self> {
        if b.len() != BYTES || !handle_count(handles) || &b[..8] != MAGIC || b[11..16] != [0; 5] || b[9] > 1 || b[10] > 1 {
            return None;
        }
        let mut root = [0u32; 4];
        for (i, word) in root.iter_mut().enumerate() {
            *word = u32::from_le_bytes(b[16 + i * 4..20 + i * 4].try_into().ok()?);
        }
        (b[8] < 64).then_some(Self { slot: b[8], msi: b[9] == 1, off: b[10] == 1, root })
    }
}

/// Everything in the handoff's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub state: State,
    pub mac: Option<[u8; 6]>,
    pub cal: Option<Vec<u8>>,
}
impl Saved {
    /// State, then a flags byte (1 MAC, 2 calibration), the MAC, a u16 calibration length and the blob.
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::from(self.state.encode());
        b.push(self.mac.is_some() as u8 | (self.cal.is_some() as u8) << 1);
        b.extend_from_slice(&self.mac.unwrap_or([0; 6]));
        let cal = self.cal.as_deref().unwrap_or(&[]);
        b.extend_from_slice(&(cal.len() as u16).to_le_bytes());
        b.extend_from_slice(cal);
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Option<Self> {
        let state = State::decode(b.get(..BYTES)?, handles)?;
        let rest = &b[BYTES..];
        let (&flags, rest) = rest.split_first()?;
        if flags > 3 || rest.len() < 8 {
            return None;
        }
        let mac: [u8; 6] = rest[..6].try_into().ok()?;
        let len = u16::from_le_bytes([rest[6], rest[7]]) as usize;
        let cal = &rest[8..];
        if cal.len() != len || len > MAX_CAL || (flags & 2 == 0 && len != 0) {
            return None;
        }
        Some(Self { state, mac: (flags & 1 != 0).then_some(mac), cal: (flags & 2 != 0).then(|| cal.to_vec()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn state_round_trips_and_rejects_the_rest() {
        let s = State { slot: 3, msi: true, off: true, root: [0x100006, 0x10100, 0xc300c000, 0x1fff1] };
        assert_eq!(State::decode(&s.encode(), HANDLES.len()), Some(s));
        assert_eq!(State::decode(&s.encode(), HANDLES.len() - 1), None);
        assert_eq!(State::decode(&s.encode(), HANDLES.len() + 1), Some(s));
        assert_eq!(State::decode(&s.encode(), HANDLES.len() + 2), None);
        let mut b = s.encode();
        b[0] = b'X';
        assert_eq!(State::decode(&b, HANDLES.len()), None);
        let mut b = s.encode();
        b[8] = 64;
        assert_eq!(State::decode(&b, HANDLES.len()), None);
        let mut b = s.encode();
        b[12] = 1;
        assert_eq!(State::decode(&b, HANDLES.len()), None);
        assert_eq!(State::decode(&s.encode()[..31], HANDLES.len()), None);
    }
    #[test]
    fn saved_carries_the_loader_data() {
        let state = State { slot: 0, msi: true, off: true, root: [6, 0x10100, 0xc100c000, 0x1fff1] };
        let saved = Saved { state, mac: Some([2, 3, 4, 5, 6, 7]), cal: Some(alloc::vec![9; 2216]) };
        assert_eq!(Saved::decode(&saved.encode(), HANDLES.len()), Some(saved.clone()));
        let bare = Saved { state, mac: None, cal: None };
        assert_eq!(Saved::decode(&bare.encode(), HANDLES.len()), Some(bare));
        let mut b = saved.encode();
        b.pop();
        assert_eq!(Saved::decode(&b, HANDLES.len()), None);
    }
}
