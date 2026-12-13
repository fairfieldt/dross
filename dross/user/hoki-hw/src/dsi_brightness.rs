// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted Qualcomm MDSS DSI command-mode DCS backlight/brightness controller
//! for the Fossil Gen 6 AUO 416p AMOLED panel (`bl_ctrl_dcs`, `MIPI_DCS_SET_DISPLAY_BRIGHTNESS = 0x51`).
//!
//! Uses Qualcomm MDSS DSI embedded command-DMA format (`dsi_cmd_dma_add` in `drivers/gpu/drm/msm/dsi/dsi_host.c`):
//! `[data0 = cmd, data1 = param, dt = 0x15, flags = 0x80 (last packet)]`.

// Qualcomm MDSS DSI v1.4+ (SDM429W rev 0x1004_0002): 0x000 is HW_VERSION, so all control regs are +4.
pub const DSI_HW_VERSION: u64 = 0x000;
pub const DSI_CTRL: u64 = 0x004;
pub const DSI_STATUS0: u64 = 0x008;
pub const DSI_CMD_DMA_CTRL: u64 = 0x03c;
pub const DSI_DMA_BASE: u64 = 0x048;
pub const DSI_DMA_LEN: u64 = 0x04c;
pub const DSI_TRIG_DMA: u64 = 0x090;
pub const DSI_INTR_CTRL: u64 = 0x110;

pub const DSI_STATUS0_CMD_DMA_BUSY: u32 = 1 << 1;
pub const DSI_STATUS0_CMD_MDP_BUSY: u32 = 1 << 2;
pub const DSI_CMD_DMA_CTRL_EMBEDDED: u32 = 1 << 28;
pub const DSI_CMD_DMA_CTRL_LOW_POWER: u32 = 1 << 26;
pub const DSI_INTR_CMD_DMA_DONE_STAT: u32 = 1 << 0;

pub const MIPI_DSI_DCS_SHORT_WRITE_PARAM: u8 = 0x15;
pub const MIPI_DCS_SET_DISPLAY_BRIGHTNESS: u8 = 0x51;
pub const MIPI_DCS_WRITE_CONTROL_DISPLAY: u8 = 0x53;

/// Encode a 1-parameter MIPI DCS Short Write (`0x15`) into Qualcomm MDSS DSI 4-byte DMA format.
#[inline]
pub const fn encode_dcs_short_write_1(cmd: u8, param: u8) -> [u8; 4] {
    [cmd, param, MIPI_DSI_DCS_SHORT_WRITE_PARAM, 0x80]
}

/// Map a user brightness percentage (`5..=100`) to the AUO 416p AMOLED `WRDISBV` range (`0x10..=0xff`).
#[inline]
pub const fn pct_to_level(pct: u8) -> u8 {
    let clamped = if pct < 5 { 5 } else if pct > 100 { 100 } else { pct };
    (((clamped as u32) * 255) / 100) as u8
}

pub trait DsiHost {
    fn read32(&mut self, offset: u64) -> u32;
    fn write32(&mut self, offset: u64, value: u32);
    fn write_dma_pkt(&mut self, pkt: [u8; 4]) -> u32;
    fn pause(&mut self);
}

/// Transmit a 1-parameter MIPI DCS command over live MDSS DSI0 in HS command mode
/// (interleaving safely between MDP5 autorefresh bursts).
pub fn send_dcs_short_write_1<H: DsiHost>(host: &mut H, cmd: u8, param: u8) -> bool {
    let ctrl = host.read32(DSI_CTRL);
    if (ctrl & 0x05) == 0 {
        return false;
    }
    // Wait briefly for any active MDP5 frame burst or prior CMD DMA to go idle.
    let mut idle = false;
    for _ in 0..200_000 {
        let st = host.read32(DSI_STATUS0);
        if (st & (DSI_STATUS0_CMD_DMA_BUSY | DSI_STATUS0_CMD_MDP_BUSY)) == 0 {
            idle = true;
            break;
        }
        host.pause();
    }
    if !idle {
        return false;
    }

    let dma_phys = host.write_dma_pkt(encode_dcs_short_write_1(cmd, param));

    // Use embedded HS command DMA (matching lk2nd/MDSS active HS link during autorefresh).
    let dma_ctl = host.read32(DSI_CMD_DMA_CTRL);
    host.write32(
        DSI_CMD_DMA_CTRL,
        (dma_ctl | DSI_CMD_DMA_CTRL_EMBEDDED) & !DSI_CMD_DMA_CTRL_LOW_POWER,
    );

    // Clear stale CMD_MODE_DMA_DONE status bit (W1C) while preserving existing mask bits.
    let intr = host.read32(DSI_INTR_CTRL);
    host.write32(DSI_INTR_CTRL, (intr & 0xffff_0000) | DSI_INTR_CMD_DMA_DONE_STAT);

    host.write32(DSI_DMA_BASE, dma_phys);
    host.write32(DSI_DMA_LEN, 4);
    host.write32(DSI_TRIG_DMA, 1);

    let mut done = false;
    for _ in 0..200_000 {
        let isr = host.read32(DSI_INTR_CTRL);
        if (isr & DSI_INTR_CMD_DMA_DONE_STAT) != 0 {
            host.write32(DSI_INTR_CTRL, (isr & 0xffff_0000) | DSI_INTR_CMD_DMA_DONE_STAT);
            done = true;
            break;
        }
        host.pause();
    }
    done
}

/// Set AUO 416p AMOLED brightness (`1..=255`) via DCS `WRCTRLD (0x53=0x20)` + `WRDISBV (0x51=level)`.
pub fn set_panel_brightness<H: DsiHost>(host: &mut H, level: u8) -> bool {
    let clamped = level.max(1);
    let _ = send_dcs_short_write_1(host, MIPI_DCS_WRITE_CONTROL_DISPLAY, 0x20);
    send_dcs_short_write_1(host, MIPI_DCS_SET_DISPLAY_BRIGHTNESS, clamped)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockDsi {
        ctrl: u32,
        dma_ctrl: u32,
        dma_base: u32,
        dma_len: u32,
        trig: u32,
        intr: u32,
        pkt: [u8; 4],
    }

    impl DsiHost for MockDsi {
        fn read32(&mut self, offset: u64) -> u32 {
            match offset {
                DSI_CTRL => self.ctrl,
                DSI_STATUS0 => 0,
                DSI_CMD_DMA_CTRL => self.dma_ctrl,
                DSI_INTR_CTRL => self.intr,
                _ => 0,
            }
        }
        fn write32(&mut self, offset: u64, value: u32) {
            match offset {
                DSI_CMD_DMA_CTRL => self.dma_ctrl = value,
                DSI_DMA_BASE => self.dma_base = value,
                DSI_DMA_LEN => self.dma_len = value,
                DSI_TRIG_DMA => {
                    self.trig = value;
                    if value == 1 {
                        self.intr |= DSI_INTR_CMD_DMA_DONE_STAT;
                    }
                }
                DSI_INTR_CTRL => self.intr &= !(value & 0xffff),
                _ => {}
            }
        }
        fn write_dma_pkt(&mut self, pkt: [u8; 4]) -> u32 {
            self.pkt = pkt;
            0xbff2_0000
        }
        fn pause(&mut self) {}
    }

    #[test]
    fn encodes_and_transmits_dcs_brightness_packet() {
        assert_eq!(encode_dcs_short_write_1(0x51, 0x80), [0x51, 0x80, 0x15, 0x80]);
        assert_eq!(pct_to_level(100), 255);
        assert_eq!(pct_to_level(50), 127);
        assert_eq!(pct_to_level(0), 12);

        let mut dsi = MockDsi {
            ctrl: 0x05,
            dma_ctrl: DSI_CMD_DMA_CTRL_LOW_POWER,
            dma_base: 0,
            dma_len: 0,
            trig: 0,
            intr: 0,
            pkt: [0; 4],
        };
        assert!(set_panel_brightness(&mut dsi, 0xc0));
        assert_eq!(dsi.pkt, [0x51, 0xc0, 0x15, 0x80]);
        assert_eq!(dsi.dma_base, 0xbff2_0000);
        assert_eq!(dsi.dma_len, 4);
        assert_eq!(dsi.trig, 1);
        assert_eq!(dsi.dma_ctrl & DSI_CMD_DMA_CTRL_EMBEDDED, DSI_CMD_DMA_CTRL_EMBEDDED);
        assert_eq!(dsi.dma_ctrl & DSI_CMD_DMA_CTRL_LOW_POWER, 0);
    }
}
