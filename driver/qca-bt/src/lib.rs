//! Qualcomm WCN3990 Bluetooth controller start-up over a 4-wire UART.
//!
//! Follows Linux v6.12 (`adc218676eef`) `drivers/bluetooth/btqca.c`, `btqca.h` and
//! `hci_qca.c` (see `PROVENANCE.md`). The crate owns no hardware: everything goes through
//! [`port::Port`], which offers bytes, a fixed list of line states, a transmitter-empty query
//! and a millisecond clock.
//!
//! - [`h4`]: H4 packet framing and a streaming receiver that also recognises the in-band sleep
//!   bytes between packets.
//! - [`ibs`]: the host side of in-band sleep, driven by explicit times.
//! - [`link`]: a byte queue over a [`port::Port`] that applies in-band sleep to every packet;
//!   after start-up its `send` and `recv` are the host stack's transport, packets without H4
//!   type bytes.
//! - [`vendor`]: the Qualcomm vendor commands and events, and the firmware file names.
//! - [`tlv`]: patch and configuration (NVM) file checks, the NVM tag edits and segmenting.
//! - [`startup`]: power pulses, version query, baud switch, downloads, reset, and shutdown, as
//!   step state machines.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod h4;
pub mod ibs;
pub mod link;
pub mod port;
pub mod startup;
pub mod tlv;
pub mod vendor;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

#[cfg(test)]
mod tests;

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
