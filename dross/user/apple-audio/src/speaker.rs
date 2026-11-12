// SPDX-License-Identifier: GPL-2.0-only
//! J413 speaker transport register plan, from Asahi Linux 6ba0637d
//! sound/soc/apple/mca.c, macaudio.c and drivers/dma/apple-admac.c. Pure
//! values only; the native owner performs the stores. See TRANSPORT.md.

/// Secondary FE (speaker arrays): MCA cluster 1, ADMAC channel 4 (`tx1a`).
pub const FE: u32 = 1;
/// BE ports of clusters 0 and 1 carry the left and right amplifiers.
pub const BE: [u32; 2] = [0, 1];
pub const RATE_HZ: u32 = 48_000;
pub const SLOTS: u32 = 8;
pub const SLOT_BITS: u32 = 32;
pub const BCLK_RATIO: u32 = SLOTS * SLOT_BITS;
pub const BCLK_HZ: u32 = RATE_HZ * BCLK_RATIO;
pub const CHANNEL: u32 = 4;
pub const FRAME_BYTES: u64 = (SLOTS * SLOT_BITS / 8) as u64;
pub const PERIOD_BYTES: u64 = 16_384;
pub const PERIODS: usize = 4;

pub const CLUSTER_STRIDE: u64 = 0x4000;
pub const SWITCH_STRIDE: u64 = 0x8000;
pub const NCO_STRIDE: u64 = 0x4000;
pub const STATUS: u64 = 0x0;
pub const MCLK_CONF: u64 = 0x4;
pub const SYNCGEN_STATUS: u64 = 0x100;
pub const SYNCGEN_MCLK_SEL: u64 = 0x104;
pub const SYNCGEN_HI_PERIOD: u64 = 0x108;
pub const SYNCGEN_LO_PERIOD: u64 = 0x10c;
pub const PORT_ENABLES: u64 = 0x600;
pub const PORT_CLOCK_SEL: u64 = 0x604;
pub const PORT_DATA_SEL: u64 = 0x608;
pub const TXA: u64 = 0x300;
pub const SERDES_STATUS: u64 = 0x0;
pub const SERDES_EN: u32 = 1;
pub const SERDES_RST: u32 = 2;
pub const TX_SERDES_CONF: u64 = 0x4;
pub const TX_SERDES_SLOTMASK: u64 = 0xc;
pub const SYNC_SEL_MASK: u32 = 7 << 16;

pub const fn cluster(cl: u32) -> u64 {
    cl as u64 * CLUSTER_STRIDE
}
/// Sync generator source and the selected FE's FSYNC duty (bclk_ratio/2 - 1 each).
pub const FE_CLOCK: [(u64, u32); 4] = [
    (SYNCGEN_MCLK_SEL, FE + 1),
    (SYNCGEN_HI_PERIOD, BCLK_RATIO / 2 - 1),
    (SYNCGEN_LO_PERIOD, (BCLK_RATIO + 1) / 2 - 1),
    (MCLK_CONF, 1 << 8),
];
/// TX SERDES CONF: NCHANS slots-1, 32-bit width, SYNC_SEL FE+1, UNK1..3.
pub const fn tx_serdes_conf() -> (u32, u32) {
    let mask = 0x1f0 | 0xf | SYNC_SEL_MASK | 0x7000;
    let value = (SLOTS - 1) | 0x100 | ((FE + 1) << 16) | 0x7000;
    (mask, value)
}
/// TX slot masks at +0xc..+0x18: all slots of an 8-slot frame are active.
pub const fn tx_slot_masks() -> [u32; 4] {
    let mask = (1u32 << SLOTS) - 1;
    [0xffff_ffff, !mask, 0xffff_ffff, !mask]
}
/// MCA switch DMA adapter A: NCHANS min(8,4), TX/RX NCHANS 2, no padding.
pub const DMA_ADAPTER: (u64, u32) = (SWITCH_STRIDE * FE as u64, (4 << 20) | (2 << 5) | (2 << 13));
/// Each BE port takes TXA data and clocks from the FE.
pub const PORT_DATA: u32 = 1 << (FE * 2);
pub const PORT_CLOCK: u32 = (FE + 1) << 8;
pub const PORT_ENABLE_BITS: u32 = 0x6 | 0x8;

pub mod admac {
    pub const TX_START: u64 = 0x0;
    pub const TX_STOP: u64 = 0x4;
    pub const TX_SRAM_SIZE: u64 = 0x94;
    pub const fn chan(ch: u32) -> u64 {
        0x8000 + ch as u64 * 0x200
    }
    pub const CTL: u64 = 0x0;
    pub const INTSTATUS1: u64 = 0x14;
    pub const INTMASK1: u64 = 0x24;
    pub const BUS_WIDTH: u64 = 0x40;
    pub const CARVEOUT: u64 = 0x50;
    pub const FIFOCTL: u64 = 0x54;
    pub const RESIDUE: u64 = 0x64;
    pub const DESC_RING: u64 = 0x70;
    pub const REPORT_RING: u64 = 0x74;
    pub const fn desc_write(ch: u32) -> u64 {
        0x10000 + (ch as u64 / 2) * 4 + (ch as u64 & 1) * 0x4000
    }
    pub const fn report_read(ch: u32) -> u64 {
        0x10100 + (ch as u64 / 2) * 4 + (ch as u64 & 1) * 0x4000
    }
    /// 32-bit words, 4-word frame window (min(channels, 4)).
    pub const BUS_WIDTH_VALUE: u32 = 0x2 | 0x20;
    /// LIMIT 0x30 words, THRESHOLD 0x18 words of 4 bytes.
    pub const FIFOCTL_VALUE: u32 = ((0x30 * 4) << 16) | (0x18 * 4);
    /// First 2048-byte TX SRAM block.
    pub const CARVEOUT_VALUE: u32 = 2048 << 16;
    pub const NOTIFY: u32 = 1 << 16;
    pub const DESC_DONE: u32 = 1;
    pub const ERR: u32 = 1 << 6;
    pub const fn start_bit(ch: u32) -> u32 {
        1 << (ch / 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn speaker_frame_and_clock_match_macaudio_secondary_fe() {
        assert_eq!(BCLK_RATIO, 256);
        assert_eq!(BCLK_HZ, 12_288_000);
        assert_eq!(FE_CLOCK, [(0x104, 2), (0x108, 127), (0x10c, 127), (0x4, 0x100)]);
        assert_eq!(tx_serdes_conf(), (0x771ff, 0x27107));
        assert_eq!(tx_slot_masks(), [0xffff_ffff, 0xffff_ff00, 0xffff_ffff, 0xffff_ff00]);
        assert_eq!(DMA_ADAPTER, (0x8000, 0x404040));
        assert_eq!((PORT_DATA, PORT_CLOCK, PORT_ENABLE_BITS), (4, 0x200, 0xe));
        assert_eq!(PERIOD_BYTES / FRAME_BYTES, 512);
    }
    #[test]
    fn admac_channel_four_registers_follow_linux_layout() {
        assert_eq!(admac::chan(CHANNEL), 0x8800);
        assert_eq!(admac::desc_write(CHANNEL), 0x10008);
        assert_eq!(admac::report_read(CHANNEL), 0x10108);
        assert_eq!(admac::start_bit(CHANNEL), 4);
        assert_eq!(admac::FIFOCTL_VALUE, 0x00c0_0060);
        assert_eq!(admac::BUS_WIDTH_VALUE, 0x22);
    }
    #[test]
    fn nco_channel_one_encodes_the_speaker_bit_clock_exactly() {
        let image = crate::nco::Image::for_j413_rate(BCLK_HZ).unwrap();
        let [div, inc1, inc2, _] = image.words();
        let rate = crate::nco::readback_j413(div, inc1, inc2).unwrap();
        assert_eq!(rate.floor_hz(), BCLK_HZ as u64);
    }
}
