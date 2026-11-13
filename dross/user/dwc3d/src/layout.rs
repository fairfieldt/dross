//! Where everything sits in the one DMA region. The region is Normal non-cacheable (`native::NcDma`), so nothing here needs to
//! avoid sharing a cache line; structures are only aligned as the controller requires. Each function (`descriptors::Class`) has
//! an area of its own, at `area(k)` for the k-th function of the configuration.
use crate::trb::ring_bytes;

pub const EVENT_BYTES: usize = 4096;
pub const EVENTS: usize = 0;
/// EP0's TRBs. Its OUT and IN directions take turns, and a data stage may chain a second TRB for a zero-length packet.
pub const EP0_TRB: usize = EVENTS + EVENT_BYTES;
pub const EP0_SETUP: usize = EP0_TRB + 64;
pub const EP0_DATA: usize = EP0_SETUP + 64;
/// Holds the longest reply: the composite configuration descriptor is 154 bytes, and a string descriptor at most 255.
pub const EP0_DATA_BYTES: usize = 512;
pub const FUNCTIONS: usize = 2;
const FIRST_AREA: usize = EP0_DATA + EP0_DATA_BYTES;

/// Offsets within a function's area.
pub const NOTIFY_SLOTS: usize = 2;
pub const NOTIFY_RING: usize = 0;
pub const NOTIFY_DATA: usize = (NOTIFY_RING + ring_bytes(NOTIFY_SLOTS)).next_multiple_of(64);
pub const RX_SLOTS: usize = 16;
pub const RX_RING: usize = NOTIFY_DATA + 64;
pub const TX_SLOTS: usize = 16;
pub const TX_RING: usize = RX_RING + ring_bytes(RX_SLOTS);
/// Each holds a whole number of bulk packets: the controller can't take an OUT transfer shorter than that, per Linux
/// `dwc3_ep0_set_sel`. Twice the largest frame, so a host's frame can't run past it unnoticed.
pub const FRAME_BUFFER: usize = 2048;
pub const RX_DATA: usize = (TX_RING + ring_bytes(TX_SLOTS)).next_multiple_of(64);
pub const TX_DATA: usize = RX_DATA + RX_SLOTS * FRAME_BUFFER;
pub const AREA_BYTES: usize = TX_DATA + TX_SLOTS * FRAME_BUFFER;

/// Where the k-th function's area starts.
pub const fn area(k: usize) -> usize {
    FIRST_AREA + k * AREA_BYTES
}

pub const BYTES: usize = area(FUNCTIONS);

const _: () = {
    assert!(EP0_TRB % 16 == 0 && FIRST_AREA % 64 == 0 && AREA_BYTES % 64 == 0);
    assert!(NOTIFY_RING % 16 == 0 && RX_RING % 16 == 0 && TX_RING % 16 == 0);
    assert!(FRAME_BUFFER % crate::descriptors::BULK_PACKET as usize == 0);
    assert!(RX_SLOTS <= 32 && TX_SLOTS <= 32);
};
