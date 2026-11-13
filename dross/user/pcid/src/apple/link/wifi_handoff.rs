// SPDX-License-Identifier: GPL-2.0-or-later
//! What a stopping Wi-Fi owner leaves the next run (DRIVER-RESTART.md): the
//! chip is powered off; the SoC side (link pages, BAR windows, the MSI
//! resource, the PCIe DMA domain and its one region) is handed over, because
//! the cold path runs once per boot and the domain cannot be created again.
//! The next run powers the chip on as after radio off.

/// Handles, in this order.
pub const HANDLES: [&str; 11] =
    ["port", "phy", "root", "wifi", "bt", "bar0", "bar0rw", "tcm", "wifi-irq", "dma-domain", "dma-memory"];
pub const BYTES: usize = 32;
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
        if b.len() != BYTES || handles != HANDLES.len() || &b[..8] != MAGIC || b[11..16] != [0; 5] || b[9] > 1 || b[10] > 1 {
            return None;
        }
        let mut root = [0u32; 4];
        for (i, word) in root.iter_mut().enumerate() {
            *word = u32::from_le_bytes(b[16 + i * 4..20 + i * 4].try_into().ok()?);
        }
        (b[8] < 64).then_some(Self { slot: b[8], msi: b[9] == 1, off: b[10] == 1, root })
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
}
