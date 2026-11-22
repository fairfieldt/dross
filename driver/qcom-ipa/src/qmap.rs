//! QMAP v1 framing, the packet format the modem and the IPA exchange
//! (`include/linux/if_rmnet.h` L9-25, `Documentation/networking/device_drivers/
//! cellular/qualcomm/rmnet.rst`).
//!
//! One frame is a four-byte header, the IP payload, and zero padding to a
//! four-byte boundary. Several frames are concatenated in one aggregation,
//! which is what the modem sends up on one GSI transfer. The header is big
//! endian; this module has no checksum extension, so a frame carries only the
//! MAP header and the IP packet.

use crate::{Error, Result};

/// `struct rmnet_map_header` bytes.
pub const HEADER_LEN: usize = 4;
/// `MAP_PAD_LEN_MASK` (`if_rmnet.h` L22).
pub const PAD_LEN_MASK: u8 = 0x3f;
/// `MAP_NEXT_HEADER_FLAG` and `MAP_CMD_FLAG` (`if_rmnet.h` L23-24).
pub const NEXT_HEADER_FLAG: u8 = 0x40;
pub const CMD_FLAG: u8 = 0x80;

/// A decoded frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame<'a> {
    pub mux_id: u8,
    /// Exactly the IP bytes, without the header or the pad.
    pub payload: &'a [u8],
}

/// The header for a payload of `len` bytes on mux `mux_id`, plus the pad the
/// frame needs. Returns the header bytes and the pad length.
pub fn header(mux_id: u8, len: usize) -> Result<([u8; 4], usize)> {
    let pad = (4 - (len & 3)) & 3;
    let total = len + pad;
    if total > u16::MAX as usize {
        return Err(Error::Range);
    }
    let mut h = [0u8; 4];
    h[0] = pad as u8;
    h[1] = mux_id;
    h[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    Ok((h, pad))
}

/// Write one framed IP packet into `out`, returning the bytes written. `out`
/// must hold the header, payload and pad.
pub fn encode(mux_id: u8, payload: &[u8], out: &mut [u8]) -> Result<usize> {
    let (h, pad) = header(mux_id, payload.len())?;
    let need = HEADER_LEN + payload.len() + pad;
    if out.len() < need {
        return Err(Error::Length);
    }
    out[..4].copy_from_slice(&h);
    out[4..4 + payload.len()].copy_from_slice(payload);
    out[4 + payload.len()..need].fill(0);
    Ok(need)
}

/// The largest frame body a receive buffer may describe.
pub const MAX_FRAME: usize = 1 << 14;

/// Walk one aggregation, calling `f` for each data frame.
///
/// Command frames (`MAP_CMD_FLAG`) are counted and skipped, not delivered: this
/// driver implements no QMAP commands. A malformed aggregation consumes nothing
/// further and is reported, so a short or over-long modem buffer becomes a
/// counted drop rather than an unbounded walk.
pub fn decode<'a>(buf: &'a [u8], mut f: impl FnMut(Frame<'a>) -> Result<()>) -> Result<Summary> {
    let mut summary = Summary::default();
    let mut at = 0;
    while at < buf.len() {
        if buf.len() - at < HEADER_LEN {
            return Err(Error::Malformed);
        }
        let flags = buf[at];
        let mux_id = buf[at + 1];
        let total = u16::from_be_bytes([buf[at + 2], buf[at + 3]]) as usize;
        if total > MAX_FRAME || at + HEADER_LEN + total > buf.len() {
            return Err(Error::Malformed);
        }
        let pad = (flags & PAD_LEN_MASK) as usize;
        if pad >= total + 1 || pad > 3 {
            return Err(Error::Malformed);
        }
        let payload = &buf[at + HEADER_LEN..at + HEADER_LEN + total - pad];
        if flags & CMD_FLAG != 0 {
            summary.commands += 1;
        } else {
            summary.frames += 1;
            summary.payload_bytes += payload.len() as u32;
            f(Frame { mux_id, payload })?;
        }
        at += HEADER_LEN + total;
    }
    Ok(summary)
}

/// What one aggregation held.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    pub frames: u32,
    pub commands: u32,
    pub payload_bytes: u32,
}

/// Check a frame's IP packet: IPv4 with a matching total length, or IPv6 with a
/// matching payload length, and no larger than `mtu`. Family 4 is returned as
/// `Ok(4)` and IPv6 as `Ok(6)`, matching OIPL's family byte.
///
/// This is the structural check `IP-LINK.md` requires of the driver, before a
/// packet is handed to the network stack; transport validation stays above.
pub fn ip_family(payload: &[u8], mtu: usize) -> Result<u8> {
    let Some(&first) = payload.first() else { return Err(Error::Malformed) };
    match first >> 4 {
        4 => {
            if payload.len() < 20 || payload.len() > mtu {
                return Err(Error::Malformed);
            }
            let total = u16::from_be_bytes([payload[2], payload[3]]) as usize;
            if total != payload.len() {
                return Err(Error::Malformed);
            }
            Ok(4)
        }
        6 => {
            if payload.len() < 40 || payload.len() > mtu {
                return Err(Error::Malformed);
            }
            let plen = u16::from_be_bytes([payload[4], payload[5]]) as usize;
            if 40 + plen != payload.len() {
                return Err(Error::Malformed);
            }
            Ok(6)
        }
        _ => Err(Error::Malformed),
    }
}
