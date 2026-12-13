// SPDX-License-Identifier: GPL-2.0-only
//! Raydium WT030 / U128BLA03 PDA2 touchscreen protocol decoder for Fossil Gen 6 (`hoki`).
//!
//! Protocol constants from `fossil-engineering/kernel-msm-fossil-cw`:
//! `drivers/input/touchscreen/raydium_wt030/raydium_i2c_ts.{h,c}`:
//! - I2C 7-bit address: `0x39` (`RAYDIUM_I2C_NID`)
//! - Page 0 select: write `[0x0a, 0x00]`
//! - Status read (`0x00`, 4 bytes): `[seq, pt_amount, gesture_status, fw_state (0x1a)]`
//! - Touch report read (`0x01`, `pt_amount * 11` bytes):
//!   `[id, x_l, x_h, y_l, y_h, p_l, p_h, wx_l, wx_h, wy_l, wy_h]`
//! - Acknowledge: write `[0x00, 0x00]`

pub const RAYDIUM_I2C_ADDR: u8 = 0x39;
pub const REG_TCH_RPT_STATUS: u8 = 0x00;
pub const REG_TCH_RPT_DATA: u8 = 0x01;
pub const REG_FW_VERSION: u8 = 0x06;
pub const REG_PAGE_SELECT: u8 = 0x0a;
pub const PAGE_0: u8 = 0x00;

pub const FW_STATE_NORMAL: u8 = 0x1a;
pub const PALM_DETECTED: u8 = 0x01;
pub const MAX_TOUCH_POINTS: usize = 2;
pub const POINT_BYTES: usize = 11;
pub const PANEL_SIZE: u16 = 416;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchPoint {
    pub id: u8,
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusPacket {
    pub seq: u8,
    pub count: u8,
    pub palm: bool,
    pub fw_state: u8,
}

impl StatusPacket {
    pub fn decode(raw: [u8; 4]) -> Option<Self> {
        let count = raw[1];
        if count as usize > MAX_TOUCH_POINTS {
            return None;
        }
        Some(Self {
            seq: raw[0],
            count,
            palm: raw[2] == PALM_DETECTED,
            fw_state: raw[3],
        })
    }

    pub fn is_healthy(&self) -> bool {
        self.fw_state == FW_STATE_NORMAL
    }
}

/// Decode `count` (0..=2) Raydium WT030 11-byte touch records, clamped to the 416x416 AMOLED.
pub fn decode_points(raw: &[u8], count: u8) -> ([Option<TouchPoint>; MAX_TOUCH_POINTS], usize) {
    let mut out = [None; MAX_TOUCH_POINTS];
    let n = (count as usize).min(MAX_TOUCH_POINTS).min(raw.len() / POINT_BYTES);
    for i in 0..n {
        let rec = &raw[i * POINT_BYTES..(i + 1) * POINT_BYTES];
        let x = u16::from_le_bytes([rec[1], rec[2]]).min(PANEL_SIZE - 1);
        let y = u16::from_le_bytes([rec[3], rec[4]]).min(PANEL_SIZE - 1);
        let pressure = u16::from_le_bytes([rec[5], rec[6]]);
        out[i] = Some(TouchPoint { id: rec[0], x, y, pressure });
    }
    (out, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_status_and_two_points() {
        let st = StatusPacket::decode([3, 2, 0, FW_STATE_NORMAL]).unwrap();
        assert!(st.is_healthy());
        assert!(!st.palm);
        assert_eq!(st.count, 2);

        let mut buf = [0u8; 22];
        // Point 0: id=0, x=208, y=104, p=50
        buf[0] = 0;
        buf[1..3].copy_from_slice(&208u16.to_le_bytes());
        buf[3..5].copy_from_slice(&104u16.to_le_bytes());
        buf[5..7].copy_from_slice(&50u16.to_le_bytes());
        // Point 1: id=1, x=500 (clamps to 415), y=399, p=30
        buf[11] = 1;
        buf[12..14].copy_from_slice(&500u16.to_le_bytes());
        buf[14..16].copy_from_slice(&399u16.to_le_bytes());
        buf[16..18].copy_from_slice(&30u16.to_le_bytes());

        let (pts, n) = decode_points(&buf, 2);
        assert_eq!(n, 2);
        assert_eq!(pts[0], Some(TouchPoint { id: 0, x: 208, y: 104, pressure: 50 }));
        assert_eq!(pts[1], Some(TouchPoint { id: 1, x: 415, y: 399, pressure: 30 }));
    }

    #[test]
    fn rejects_out_of_range_count() {
        assert_eq!(StatusPacket::decode([1, 9, 0, FW_STATE_NORMAL]), None);
    }
}
