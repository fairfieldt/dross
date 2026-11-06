//! Where everything sits in the one DMA region. Nothing on this phone snoops the CPU's caches, so anything the device writes
//! starts on a cache line and shares it with nothing the CPU writes.
use crate::trb::LINE;

pub const EVENT_BYTES: usize = 4096;
pub const EVENTS: usize = 0;
/// EP0's TRBs. Its OUT and IN directions take turns, and a data stage may chain a second TRB for a zero-length packet.
pub const EP0_TRB: usize = EVENTS + EVENT_BYTES;
pub const EP0_SETUP: usize = EP0_TRB + LINE;
pub const EP0_DATA: usize = EP0_SETUP + LINE;
/// Holds the longest reply: the configuration descriptor is 80 bytes, and a string descriptor at most 255.
pub const EP0_DATA_BYTES: usize = 512;
pub const NOTIFY_LINES: usize = 2;
pub const NOTIFY_RING: usize = EP0_DATA + EP0_DATA_BYTES;
pub const NOTIFY_DATA: usize = NOTIFY_RING + NOTIFY_LINES * LINE;
pub const RX_LINES: usize = 16;
pub const RX_RING: usize = NOTIFY_DATA + LINE;
pub const TX_LINES: usize = 16;
pub const TX_RING: usize = RX_RING + RX_LINES * LINE;
/// Each holds a whole number of bulk packets: the controller can't take an OUT transfer shorter than that, per Linux
/// `dwc3_ep0_set_sel`. Twice the largest frame, so a host's frame can't run past it unnoticed.
pub const FRAME_BUFFER: usize = 2048;
pub const RX_DATA: usize = TX_RING + TX_LINES * LINE;
pub const TX_DATA: usize = RX_DATA + RX_LINES * FRAME_BUFFER;
pub const BYTES: usize = TX_DATA + TX_LINES * FRAME_BUFFER;

const _: () = {
    assert!(EP0_DATA_BYTES % LINE == 0 && FRAME_BUFFER % LINE == 0 && EVENT_BYTES % LINE == 0);
    assert!(TX_RING % LINE == 0 && RX_DATA % LINE == 0 && TX_DATA % LINE == 0);
    assert!(FRAME_BUFFER % crate::descriptors::BULK_PACKET as usize == 0);
    assert!(RX_LINES <= 32 && TX_LINES <= 32);
};
