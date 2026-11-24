//! H.264 Annex E video signal information for files without a container color box.
use rusty_h264_common::BitReader;

/// The decoder validates the SPS and supports 8-bit progressive 4:2:0. Walk
/// the variable-length fields preceding VUI to read the source matrix and range.
pub(super) fn signal(rbsp: &[u8]) -> Option<(bool, bool)> {
    let mut r = BitReader::new(rbsp);
    let profile = r.read_bits(8).ok()?;
    r.skip_bits(16).ok()?; // constraints, level
    r.read_ue().ok()?; // sps id
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        if r.read_ue().ok()? != 1 {
            return None;
        } // chroma format
        r.read_ue().ok()?; // luma bit depth
        r.read_ue().ok()?; // chroma bit depth
        r.read_bit().ok()?; // transform bypass
        if r.read_bit().ok()? {
            for i in 0..8 {
                if r.read_bit().ok()? {
                    let mut scale = 8i64;
                    for _ in 0..if i < 6 { 16 } else { 64 } {
                        scale = (scale + i64::from(r.read_se().ok()?)).rem_euclid(256);
                        if scale == 0 {
                            break;
                        }
                    }
                }
            }
        }
    }
    r.read_ue().ok()?; // maximum frame number
    match r.read_ue().ok()? {
        0 => {
            r.read_ue().ok()?;
        }
        1 => {
            r.read_bit().ok()?;
            r.read_se().ok()?;
            r.read_se().ok()?;
            let n = r.read_ue().ok()?;
            if n > 255 {
                return None;
            }
            for _ in 0..n {
                r.read_se().ok()?;
            }
        }
        2 => (),
        _ => return None,
    }
    r.read_ue().ok()?; // reference frames
    r.read_bit().ok()?; // gaps
    r.read_ue().ok()?; // width
    r.read_ue().ok()?; // height
    if !r.read_bit().ok()? {
        return None;
    } // frame coded
    r.read_bit().ok()?; // direct 8x8 inference
    if r.read_bit().ok()? {
        for _ in 0..4 {
            r.read_ue().ok()?;
        }
    }
    if !r.read_bit().ok()? {
        return None;
    } // no VUI
    if r.read_bit().ok()? && r.read_bits(8).ok()? == 255 {
        r.skip_bits(32).ok()?; // extended sample aspect ratio
    }
    if r.read_bit().ok()? {
        r.read_bit().ok()?;
    } // overscan
    if !r.read_bit().ok()? {
        return None;
    } // no video signal description
    r.skip_bits(3).ok()?; // video format
    let full_range = r.read_bit().ok()?;
    let bt709 = if r.read_bit().ok()? {
        r.skip_bits(16).ok()?; // primaries, transfer
        r.read_bits(8).ok()? == 1
    } else {
        false
    };
    Some((bt709, full_range))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limited_and_full_range_h264_without_container_color_boxes() {
        assert_eq!(
            signal(&[
                0x64, 0x0, 0xc, 0xac, 0xd9, 0x41, 0x41, 0x9f, 0x9f, 0x1, 0x6a, 0x4, 0x4, 0x2, 0x80,
                0x0, 0x0, 0x0, 0x80, 0x0, 0x0, 0xc, 0x7, 0x8a, 0x14, 0xcb
            ]),
            Some((true, false))
        );
        assert_eq!(
            signal(&[
                0x42, 0xc0, 0xb, 0xd9, 0x1, 0x41, 0x9f, 0x9f, 0x1, 0x6e, 0x4, 0x4, 0x2, 0x80, 0x0,
                0x0, 0x0, 0x80, 0x0, 0x0, 0xc, 0x7, 0x8a, 0x15, 0x24
            ]),
            Some((true, true))
        );
        assert_eq!(
            signal(&[
                0x64, 0x0, 0xc, 0xac, 0xd9, 0x41, 0x41, 0x9f, 0x9f, 0x1, 0x10, 0x0, 0x0, 0x0, 0x10,
                0x0, 0x0, 0x1, 0x80, 0xf1, 0x42, 0x99, 0x60
            ]),
            None
        );
    }
}
