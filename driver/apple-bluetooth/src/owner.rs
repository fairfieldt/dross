// SPDX-License-Identifier: GPL-2.0-or-later
//! What the Bluetooth process and the PCIe owner (`apple-pcie-link`) agree on.
//! The owner holds the DART domain, the root port and the chip's power; the
//! Bluetooth process holds only its own function. They talk over one channel
//! in 8-byte messages: operation u32, argument u32, little endian.

/// Bluetooth's DMA region in the shared DART domain.
pub const DMA_IOVA: u64 = 0x400000;
pub const DMA_BYTES: u64 = 2 << 20;
/// PCI bus addresses for the Bluetooth BARs; the CPU sees them 0x6_0000_0000 higher.
pub const BAR2_BUS: u32 = 0xc200_0000;
pub const BAR0_BUS: u32 = 0xc300_0000;
/// Root port memory base/limit covering both functions: c0000000..c30fffff.
pub const ROOT_MEMORY: u32 = 0xc300_c000;
/// Requester ID of 01:00.1.
pub const REQUESTER: u32 = 0x101;

/// Bluetooth to owner, first: asks for the DMA region. The owner allocated and
/// mapped it before any bus mastering and keeps it; each Bluetooth process,
/// including one started again on a running system, gets it lent with `MAPPED`.
pub const MAP: u32 = 1;
/// Argument 1: Bluetooth wants the chip powered; 0: it does not.
pub const WANTED: u32 = 2;
/// Bluetooth has stopped all BAR and DMA traffic for this power generation.
pub const QUIESCED: u32 = 3;

/// Owner to Bluetooth. Argument 0: the region's Memory handle is attached;
/// otherwise there is none and Bluetooth stays off.
pub const MAPPED: u32 = 0x81;
/// The chip is powered, the root window and requester route are in place and
/// Wi-Fi's firmware is up: set up the function and start. Argument: generation.
pub const GO: u32 = 0x82;
/// The chip is about to lose power: stop, then answer `QUIESCED`. Argument: generation.
pub const QUIESCE: u32 = 0x83;

pub fn message(operation: u32, argument: u32) -> [u8; 8] {
    let mut out = [0; 8];
    out[..4].copy_from_slice(&operation.to_le_bytes());
    out[4..].copy_from_slice(&argument.to_le_bytes());
    out
}
pub fn parse(bytes: &[u8]) -> Option<(u32, u32)> {
    let b: &[u8; 8] = bytes.try_into().ok()?;
    Some((u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u32::from_le_bytes([b[4], b[5], b[6], b[7]])))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn messages_round_trip_and_other_sizes_are_refused() {
        assert_eq!(message(QUIESCE, 7), [0x83, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(parse(&message(GO, u32::MAX)), Some((GO, u32::MAX)));
        assert_eq!(parse(&[0; 7]), None);
        assert_eq!(parse(&[0; 9]), None);
    }
}
