// SPDX-License-Identifier: GPL-2.0-or-later
//! The DCP iBoot display service on EPIC endpoint 0x23: panel power, hot-plug
//! state, timing/color modes and simple swaps. Reference: Asahi Linux
//! contributors, m1n1 cf37927d src/dcp_iboot.c and src/dcp_iboot.h.
use crate::Error;

pub const ENDPOINT: u8 = 0x23;
/// The provider class whose announced channel carries these commands.
pub const SERVICE: &[u8] = b"disp0-service";
/// EPIC command sub-type for every iBoot command.
pub const SUBTYPE: u16 = 0xc0;
/// m1n1's transmit and receive buffer sizes.
pub const BUFFER: usize = 0x4000;
/// op, len, two reserved words.
const TX_HEADER: usize = 16;
/// op, len.
const RX_HEADER: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Op {
    SetSurface = 1,
    SetPower = 2,
    GetHpd = 3,
    GetTimingModes = 4,
    GetColorModes = 5,
    SetMode = 6,
    SwapBegin = 15,
    SwapSetLayer = 16,
    SwapEnd = 18,
}

/// Write one command into the transmit buffer `out`; returns its length.
pub fn encode(op: Op, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let len = TX_HEADER + payload.len();
    if len > out.len().min(BUFFER) {
        return Err(Error::Bounds);
    }
    out[..len].fill(0);
    out[..4].copy_from_slice(&(op as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    out[TX_HEADER..len].copy_from_slice(payload);
    Ok(len)
}
/// Panel power: off blanks the internal display, on restores it. The source
/// sends a one-byte payload.
pub fn set_power(on: bool, out: &mut [u8]) -> Result<usize, Error> {
    encode(Op::SetPower, &[on as u8], out)
}
/// The response payload in the receive buffer, `len` bytes as the reply reports.
pub fn response(rx: &[u8], len: usize) -> Result<&[u8], Error> {
    let rx = rx.get(..len).ok_or(Error::Bounds)?;
    // SetPower's reply on hallow is shorter than a header: no payload. m1n1
    // reads only the command's return code, so accept it.
    if rx.len() < RX_HEADER {
        return Ok(&[]);
    }
    let declared = u32::from_le_bytes(rx[4..8].try_into().unwrap()) as usize;
    // The declared length covers the header; never trust it past the reply.
    let end = declared.clamp(RX_HEADER, rx.len());
    Ok(&rx[RX_HEADER..end])
}
fn u32_at(b: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        b.get(at..at + 4).ok_or(Error::Bounds)?.try_into().unwrap(),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hpd {
    pub connected: bool,
    pub timing_modes: u32,
    pub color_modes: u32,
}
pub fn hpd(payload: &[u8]) -> Result<Hpd, Error> {
    Ok(Hpd {
        connected: *payload.first().ok_or(Error::Bounds)? != 0,
        timing_modes: u32_at(payload, 4)?,
        color_modes: u32_at(payload, 8)?,
    })
}

/// 24 bytes each in the source. `fps` is the firmware's raw value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingMode {
    pub valid: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub reserved: [u8; 8],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorMode {
    pub valid: u32,
    pub colorimetry: u32,
    pub eotf: u32,
    pub encoding: u32,
    pub bpp: u32,
    pub reserved: [u8; 4],
}
const MODE: usize = 24;
fn records(payload: &[u8]) -> Result<impl Iterator<Item = &[u8]>, Error> {
    let count = u32_at(payload, 0)? as usize;
    let bytes = count.checked_mul(MODE).ok_or(Error::Bounds)?;
    let list = payload.get(4..4 + bytes).ok_or(Error::Bounds)?;
    Ok(list.chunks_exact(MODE))
}
pub fn timing_modes(payload: &[u8]) -> Result<impl Iterator<Item = TimingMode> + '_, Error> {
    Ok(records(payload)?.map(|r| TimingMode {
        valid: u32_at(r, 0).unwrap(),
        width: u32_at(r, 4).unwrap(),
        height: u32_at(r, 8).unwrap(),
        fps: u32_at(r, 12).unwrap(),
        reserved: r[16..24].try_into().unwrap(),
    }))
}
pub fn color_modes(payload: &[u8]) -> Result<impl Iterator<Item = ColorMode> + '_, Error> {
    Ok(records(payload)?.map(|r| ColorMode {
        valid: u32_at(r, 0).unwrap(),
        colorimetry: u32_at(r, 4).unwrap(),
        eotf: u32_at(r, 8).unwrap(),
        encoding: u32_at(r, 12).unwrap(),
        bpp: u32_at(r, 16).unwrap(),
        reserved: r[20..24].try_into().unwrap(),
    }))
}
pub fn set_mode(t: &TimingMode, c: &ColorMode, out: &mut [u8]) -> Result<usize, Error> {
    let mut p = [0u8; 2 * MODE];
    for (i, v) in [t.valid, t.width, t.height, t.fps].into_iter().enumerate() {
        p[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    p[16..24].copy_from_slice(&t.reserved);
    for (i, v) in [c.valid, c.colorimetry, c.eotf, c.encoding, c.bpp]
        .into_iter()
        .enumerate()
    {
        p[MODE + i * 4..MODE + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    p[MODE + 20..].copy_from_slice(&c.reserved);
    encode(Op::SetMode, &p, out)
}

/// Surface formats the source names; `W30r` is the 10-bit format m1n1 scans out.
pub mod format {
    pub const BGRA: u32 = 1;
    pub const RGBA: u32 = 3;
    pub const W30R: u32 = 9;
}
pub const ADDR_PLANAR: u32 = 1;
pub const EOTF_GAMMA_SDR: u32 = 1;
/// m1n1's colorspace for its scanout surface.
pub const COLORSPACE_SCANOUT: u32 = 2;

/// One plane; 44 packed bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Plane {
    pub addr: u64,
    pub tile_size: u32,
    pub stride: u32,
    pub addr_format: u32,
}
/// A layer; 164 packed bytes. `addr` values are device addresses that both the
/// DCP and display DARTs translate to the same memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Layer {
    pub planes: [Plane; 3],
    pub plane_count: u32,
    pub width: u32,
    pub height: u32,
    pub surface_format: u32,
    pub colorspace: u32,
    pub eotf: u32,
    pub transform: u8,
}
const PLANE: usize = 44;
pub const LAYER: usize = 3 * PLANE + 32;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub w: u32,
    pub h: u32,
    pub x: u32,
    pub y: u32,
}
impl Layer {
    /// One planar surface, as m1n1's display_swap builds it.
    pub fn planar(addr: u64, stride: u32, width: u32, height: u32, surface_format: u32) -> Self {
        let mut layer = Self {
            plane_count: 1,
            width,
            height,
            surface_format,
            colorspace: COLORSPACE_SCANOUT,
            eotf: EOTF_GAMMA_SDR,
            ..Self::default()
        };
        layer.planes[0] = Plane {
            addr,
            stride,
            addr_format: ADDR_PLANAR,
            ..Plane::default()
        };
        layer
    }
    fn write(&self, out: &mut [u8]) {
        out[..LAYER].fill(0);
        for (i, p) in self.planes.iter().enumerate() {
            let b = &mut out[i * PLANE..(i + 1) * PLANE];
            b[4..12].copy_from_slice(&p.addr.to_le_bytes());
            b[12..16].copy_from_slice(&p.tile_size.to_le_bytes());
            b[16..20].copy_from_slice(&p.stride.to_le_bytes());
            b[36..40].copy_from_slice(&p.addr_format.to_le_bytes());
        }
        let tail = 3 * PLANE + 4;
        for (i, v) in [
            self.plane_count,
            self.width,
            self.height,
            self.surface_format,
            self.colorspace,
            self.eotf,
        ]
        .into_iter()
        .enumerate()
        {
            out[tail + i * 4..tail + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out[tail + 24] = self.transform;
    }
}
fn rect(r: &Rect, out: &mut [u8]) {
    for (i, v) in [r.w, r.h, r.x, r.y].into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
}
/// The `SetSurface` payload: one packed layer.
pub fn surface(layer: &Layer) -> [u8; LAYER] {
    let mut p = [0u8; LAYER];
    layer.write(&mut p);
    p
}
/// Replace the scanout surface in one command.
pub fn set_surface(layer: &Layer, out: &mut [u8]) -> Result<usize, Error> {
    encode(Op::SetSurface, &surface(layer), out)
}
/// The swap ID `SwapBegin` returns.
pub fn swap_id(payload: &[u8]) -> Result<u32, Error> {
    u32_at(payload, 12)
}
/// One layer of a swap, in the 13.3-and-later layout (two words after the layer).
pub fn swap_set_layer(
    id: u32,
    layer: &Layer,
    src: &Rect,
    dst: &Rect,
    out: &mut [u8],
) -> Result<usize, Error> {
    let mut p = [0u8; 8 + LAYER + 8 + 32 + 4];
    p[4..8].copy_from_slice(&id.to_le_bytes());
    layer.write(&mut p[8..8 + LAYER]);
    rect(src, &mut p[8 + LAYER + 8..]);
    rect(dst, &mut p[8 + LAYER + 24..]);
    encode(Op::SwapSetLayer, &p, out)
}
pub fn swap_end(out: &mut [u8]) -> Result<usize, Error> {
    encode(Op::SwapEnd, &[0; 12], out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_power_matches_the_source_frame() {
        let mut out = [0xffu8; 64];
        assert_eq!(set_power(false, &mut out).unwrap(), 17);
        assert_eq!(
            &out[..17],
            &[2, 0, 0, 0, 17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(set_power(true, &mut out).unwrap(), 17);
        assert_eq!(out[16], 1);
        assert!(encode(Op::GetHpd, &[0; 64], &mut out).is_err());
    }

    #[test]
    fn hpd_and_modes_decode_with_bounds() {
        let mut rx = [0u8; 64];
        rx[..4].copy_from_slice(&3u32.to_le_bytes());
        rx[4..8].copy_from_slice(&20u32.to_le_bytes());
        rx[8] = 1;
        rx[12..16].copy_from_slice(&2u32.to_le_bytes());
        rx[16..20].copy_from_slice(&1u32.to_le_bytes());
        let h = hpd(response(&rx, 20).unwrap()).unwrap();
        assert_eq!(
            h,
            Hpd {
                connected: true,
                timing_modes: 2,
                color_modes: 1
            }
        );
        assert!(hpd(response(&rx, 12).unwrap()).is_err());
        // A reply without a header has no payload (SetPower on hallow).
        assert_eq!(response(&rx, 0).unwrap(), &[] as &[u8]);
        assert_eq!(response(&rx, 4).unwrap(), &[] as &[u8]);
        assert!(response(&rx, 65).is_err());

        let mut p = [0u8; 4 + 2 * MODE];
        p[..4].copy_from_slice(&2u32.to_le_bytes());
        for (i, (w, h)) in [(2560u32, 1664u32), (1470, 956)].into_iter().enumerate() {
            let r = 4 + i * MODE;
            p[r..r + 4].copy_from_slice(&1u32.to_le_bytes());
            p[r + 4..r + 8].copy_from_slice(&w.to_le_bytes());
            p[r + 8..r + 12].copy_from_slice(&h.to_le_bytes());
            p[r + 12..r + 16].copy_from_slice(&(60u32 << 16).to_le_bytes());
        }
        let modes: [TimingMode; 2] = {
            let mut it = timing_modes(&p).unwrap();
            [it.next().unwrap(), it.next().unwrap()]
        };
        assert_eq!((modes[0].width, modes[0].height), (2560, 1664));
        assert_eq!(modes[1].fps, 60 << 16);
        assert!(timing_modes(&p[..4 + MODE]).is_err());
        p[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(timing_modes(&p).is_err());
    }

    #[test]
    fn set_mode_round_trips_both_records() {
        let t = TimingMode {
            valid: 1,
            width: 2560,
            height: 1664,
            fps: 60 << 16,
            reserved: [7; 8],
        };
        let c = ColorMode {
            valid: 1,
            colorimetry: 1,
            eotf: 1,
            encoding: 1,
            bpp: 8,
            reserved: [9; 4],
        };
        let mut out = [0u8; 128];
        let n = set_mode(&t, &c, &mut out).unwrap();
        assert_eq!(n, TX_HEADER + 2 * MODE);
        let mut list = [0u8; 4 + MODE];
        list[..4].copy_from_slice(&1u32.to_le_bytes());
        list[4..].copy_from_slice(&out[TX_HEADER..TX_HEADER + MODE]);
        assert_eq!(timing_modes(&list).unwrap().next().unwrap(), t);
        list[4..].copy_from_slice(&out[TX_HEADER + MODE..n]);
        assert_eq!(color_modes(&list).unwrap().next().unwrap(), c);
    }

    #[test]
    fn layers_use_the_packed_source_offsets() {
        let layer = Layer::planar(0x8_1234_0000, 10240, 2560, 1664, format::W30R);
        let mut out = [0u8; 512];
        let n = set_surface(&layer, &mut out).unwrap();
        assert_eq!(n, TX_HEADER + 164);
        let p = &out[TX_HEADER..n];
        assert_eq!(&p[4..12], &0x8_1234_0000u64.to_le_bytes());
        assert_eq!(&p[16..20], &10240u32.to_le_bytes());
        assert_eq!(&p[36..40], &ADDR_PLANAR.to_le_bytes());
        assert!(p[44..132].iter().all(|&b| b == 0));
        let tail = &p[132..];
        let words: [u32; 7] = core::array::from_fn(|i| {
            u32::from_le_bytes(tail[i * 4..i * 4 + 4].try_into().unwrap())
        });
        assert_eq!(
            words,
            [
                0,
                1,
                2560,
                1664,
                format::W30R,
                COLORSPACE_SCANOUT,
                EOTF_GAMMA_SDR
            ]
        );

        let r = Rect {
            w: 2560,
            h: 1664,
            x: 0,
            y: 0,
        };
        let n = swap_set_layer(7, &layer, &r, &r, &mut out).unwrap();
        assert_eq!(n, TX_HEADER + 216);
        let p = &out[TX_HEADER..n];
        assert_eq!(&p[4..8], &7u32.to_le_bytes());
        assert_eq!(&p[8 + 4..8 + 12], &0x8_1234_0000u64.to_le_bytes());
        assert_eq!(&p[180..184], &2560u32.to_le_bytes());
        assert_eq!(&p[196..200], &2560u32.to_le_bytes());
        assert_eq!(&p[212..216], &[0; 4]);
        assert_eq!(swap_end(&mut out).unwrap(), TX_HEADER + 12);
        let mut begin = [0u8; 20];
        begin[12..16].copy_from_slice(&42u32.to_le_bytes());
        assert_eq!(swap_id(&begin).unwrap(), 42);
        assert!(swap_id(&begin[..15]).is_err());
    }
}
