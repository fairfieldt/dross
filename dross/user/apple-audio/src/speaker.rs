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
/// The slow NCO rate, about 4.4 ppm below nominal. Hallow's sample clock runs
/// about 1.4-2.1 ppm fast against the system clock at nominal and 2.3 ppm slow at
/// this rate, so the owner alternates between the two to keep each capture's lag
/// behind its nominal stamp within a few milliseconds for any session length.
pub const NCO_HZ: u32 = BCLK_HZ - 54;
pub const CHANNEL: u32 = 4;
/// Four speaker channels in slots 0..3 of the 8-slot frame (macaudio crop).
pub const PLAYBACK_CHANNELS: u32 = 4;
pub const FRAME_BYTES: u64 = (PLAYBACK_CHANNELS * SLOT_BITS / 8) as u64;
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
/// TX slot masks at +0xc..+0x18: frame mask 0xff, cropped to four channels.
pub const fn tx_slot_masks() -> [u32; 4] {
    let mask = (1u32 << SLOTS) - 1;
    let used = (1u32 << PLAYBACK_CHANNELS) - 1;
    [0xffff_ffff, !used, 0xffff_ffff, !mask]
}
pub const TX_BITSTART: u64 = 0x8;

/// Speaker sense: FE cluster 2 RXB (consumer of the speaker port clock),
/// 16 slots of 16 bits, eight channels I/V pairs, ADMAC channel 11 (`rx2b`).
pub mod sense {
    pub const FE: u32 = 2;
    pub const CHANNEL: u32 = 11;
    pub const SLOTS: u32 = 16;
    pub const CHANNELS: usize = 8;
    pub const FRAMES: u64 = 4096;
    pub const PERIOD_BYTES: u64 = FRAMES * CHANNELS as u64 * 2;
    pub const PERIODS: usize = 4;
    pub const RXB: u64 = 0x400;
    pub const RX_SERDES_PORT: u64 = 0x4;
    pub const RX_SERDES_CONF: u64 = 0x8;
    pub const RX_BITSTART: u64 = 0xc;
    pub const RX_SLOTMASK: u64 = 0x10;
    /// Both speaker BE ports; the woofers zero the other side's sense slots.
    pub const PORTMASK: u32 = 0x3;
    /// Non-provider sync generator: follow port 0's clock (port + 7).
    pub const MCLK_SEL: u32 = 0 + 7;
    pub const fn rx_serdes_conf() -> (u32, u32) {
        let mask = 0x1f0 | 0xf | super::SYNC_SEL_MASK | 0x1000 | 0x2000 | 0x4000 | 0x8000;
        let value = (SLOTS - 1) | 0x40 | ((FE + 1) << 16) | 0x1000 | 0x2000 | 0x8000;
        (mask, value)
    }
    pub const RX_SLOT_MASKS: [u32; 2] = [0xffff_ffff, !0xff];
    /// DMA adapter B: NCHANS min(8,4), 16-bit samples padded to 32.
    pub const DMA_ADAPTER: (u64, u32) =
        (super::SWITCH_STRIDE * FE as u64 + 0x4000, (4 << 20) | (2 << 5) | (2 << 13) | 16 | (16 << 8));
    pub const BUS_WIDTH_VALUE: u32 = 0x1 | 0x20;
    pub const FIFOCTL_VALUE: u32 = ((0x30 * 2) << 16) | (0x18 * 2);
    /// Contiguous capture k from a sample-clock anchor: 4096 frames at 48 kHz,
    /// floored so consecutive spans abut and last 85,333,333 or ..334 ns.
    pub const fn capture(anchor_ns: u64, k: u64) -> (u64, u64) {
        const fn at(anchor_ns: u64, n: u64) -> u64 {
            anchor_ns + n * FRAMES * 1_000_000_000 / super::RATE_HZ as u64
        }
        (at(anchor_ns, k), at(anchor_ns, k + 1))
    }
    /// Per-channel mean, RMS and peak over one interleaved S16 period. These
    /// derived values are all that leaves the owner; samples are not kept.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Stats {
        pub mean: [i32; CHANNELS],
        pub rms: [u32; CHANNELS],
        pub peak: [u16; CHANNELS],
    }
    pub fn stats(samples: &[i16]) -> Option<Stats> {
        if samples.is_empty() || samples.len() % CHANNELS != 0 {
            return None;
        }
        let frames = (samples.len() / CHANNELS) as i64;
        let mut sum = [0i64; CHANNELS];
        let mut squares = [0u64; CHANNELS];
        let mut s = Stats::default();
        for frame in samples.chunks_exact(CHANNELS) {
            for (c, &v) in frame.iter().enumerate() {
                sum[c] += v as i64;
                squares[c] += (v as i64 * v as i64) as u64;
                s.peak[c] = s.peak[c].max(v.unsigned_abs());
            }
        }
        for c in 0..CHANNELS {
            s.mean[c] = (sum[c] / frames) as i32;
            s.rms[c] = isqrt(squares[c] / frames as u64) as u32;
        }
        Some(s)
    }
    const fn isqrt(n: u64) -> u64 {
        let mut x = n;
        let mut y = (x + 1) / 2;
        while y < x {
            x = y;
            y = (x + n / x) / 2;
        }
        x
    }
}
/// MCA switch DMA adapter A: NCHANS min(8,4), TX/RX NCHANS 2, no padding.
pub const DMA_ADAPTER: (u64, u32) = (SWITCH_STRIDE * FE as u64, (4 << 20) | (2 << 5) | (2 << 13));
/// Each BE port takes TXA data and clocks from the FE.
pub const PORT_DATA: u32 = 1 << (FE * 2);
pub const PORT_CLOCK: u32 = (FE + 1) << 8;
pub const PORT_ENABLE_BITS: u32 = 0x6 | 0x8;

/// Low-level test tone: 750 Hz (64 samples per cycle, so a 1024-frame period
/// holds exactly 16 cycles and the cyclic ring has no seam) at `amplitude`
/// of full scale, S32 in all four playback channels.
pub fn tone(frames: &mut [[i32; PLAYBACK_CHANNELS as usize]], amplitude: f64) {
    const N: usize = 64;
    for (i, frame) in frames.iter_mut().enumerate() {
        let x = 2.0 * core::f64::consts::PI * (i % N) as f64 / N as f64;
        // sin(x) for x in [0, 2π): fold to [-π, π] and use a 9th-order series.
        let y = if x > core::f64::consts::PI { x - 2.0 * core::f64::consts::PI } else { x };
        let y2 = y * y;
        let sin = y * (1.0 - y2 / 6.0 * (1.0 - y2 / 20.0 * (1.0 - y2 / 42.0 * (1.0 - y2 / 72.0))));
        let v = (sin * amplitude * i32::MAX as f64) as i32;
        *frame = [v; PLAYBACK_CHANNELS as usize];
    }
}
/// The model's decision is a per-speaker volume limit in mB (speakersafetyd's
/// volume cap, speakers in j413.conf order: Left Woofer, Right Woofer, Left
/// Tweeter, Right Tweeter). One digital volume `dvc` (0.5 dB steps below 0 dB)
/// applied to all four amplifiers is admitted when it is at or below every
/// limit; the muted setting (above 0xc8) always is.
pub fn admits(dvc: u8, limits: &[i32; 4]) -> bool {
    dvc > 0xc8 || limits.iter().all(|&limit| -(dvc as i32 * 50) <= limit)
}
pub mod admac {
    pub const TX_START: u64 = 0x0;
    pub const TX_STOP: u64 = 0x4;
    pub const RX_START: u64 = 0x8;
    pub const RX_STOP: u64 = 0xc;
    pub const RX_SRAM_SIZE: u64 = 0x98;
    pub const TX_SRAM_SIZE: u64 = 0x94;
    pub const fn chan(ch: u32) -> u64 {
        0x8000 + ch as u64 * 0x200
    }
    pub const CTL: u64 = 0x0;
    pub const CTL_RST_RINGS: u32 = 1;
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
        assert_eq!(tx_slot_masks(), [0xffff_ffff, 0xffff_fff0, 0xffff_ffff, 0xffff_ff00]);
        assert_eq!(DMA_ADAPTER, (0x8000, 0x404040));
        assert_eq!((PORT_DATA, PORT_CLOCK, PORT_ENABLE_BITS), (4, 0x200, 0xe));
        assert_eq!(PERIOD_BYTES / FRAME_BYTES, 1024);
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
    fn sense_fe_matches_linux_rxb_capture_and_iv_layout() {
        assert_eq!(sense::rx_serdes_conf(), (0x7f1ff, 0x3b04f));
        assert_eq!(sense::DMA_ADAPTER, (0x14000, 0x404050 | 0x1000));
        assert_eq!(sense::PERIOD_BYTES, 65536);
        assert_eq!(admac::chan(sense::CHANNEL), 0x9600);
        assert_eq!(admac::report_read(sense::CHANNEL), 0x10100 + 5 * 4 + 0x4000);
        assert_eq!(admac::start_bit(sense::CHANNEL), 1 << 5);
    }
    #[test]
    fn captures_abut_and_meet_the_kernel_duration_bounds() {
        let mut end = sense::capture(1_000, 0).1;
        for k in 1..1000 {
            let (start, next) = sense::capture(1_000, k);
            assert_eq!(start, end);
            assert!((85_333_333..=85_333_334).contains(&(next - start)));
            end = next;
        }
    }
    #[test]
    fn derived_sense_values_are_per_channel() {
        let mut samples = [0i16; 16];
        samples[0] = 300;
        samples[8] = -100;
        samples[7] = i16::MIN;
        let s = sense::stats(&samples).unwrap();
        assert_eq!((s.mean[0], s.rms[0], s.peak[0]), (100, 223, 300));
        assert_eq!(s.peak[7], 32768);
        assert_eq!(sense::stats(&samples[..15]), None);
    }
    #[test]
    fn model_limits_admit_only_volumes_at_or_below_them() {
        // hallow's first decision (warm startup): -12.47 dB woofers, -19.63 dB tweeters.
        let first = [-1247, -1247, -1963, -1963];
        assert!(admits(0x28, &first));
        assert!(!admits(0x27, &first));
        assert!(!admits(0x00, &first));
        assert!(admits(0xc9, &[-10_000; 4]));
        assert!(admits(0xc8, &[-9_999; 4]));
        assert!(!admits(0xc8, &[-10_001; 4]));
    }
    #[test]
    fn tone_is_a_seamless_low_level_sine() {
        let mut frames = [[0i32; 4]; 1024];
        tone(&mut frames, 0.1);
        let peak = frames.iter().map(|f| f[0].unsigned_abs()).max().unwrap();
        let full = i32::MAX as u32;
        assert!(peak > full / 10 - full / 1000 && peak <= full / 10 + full / 1000, "{peak}");
        assert_eq!(frames[0], [0; 4]);
        assert_eq!(frames[16][0], frames[16 + 64][0]);
        assert!(frames[1023][0] < 0 && frames[1023][0] > -(full as i32) / 100);
        let sum: i64 = frames.iter().map(|f| f[0] as i64).sum();
        assert!(sum.unsigned_abs() / 1024 < full as u64 / 1000);
    }
    #[test]
    fn nco_channel_one_encodes_the_speaker_bit_clock_exactly() {
        let image = crate::nco::Image::for_j413_rate(BCLK_HZ).unwrap();
        let [div, inc1, inc2, _] = image.words();
        let rate = crate::nco::readback_j413(div, inc1, inc2).unwrap();
        assert_eq!(rate.floor_hz(), BCLK_HZ as u64);
    }
    #[test]
    fn switching_nco_rates_live_changes_only_the_increments() {
        let a = crate::nco::Image::for_j413_rate(BCLK_HZ).unwrap().words();
        let b = crate::nco::Image::for_j413_rate(NCO_HZ).unwrap().words();
        assert_eq!((a[0], a[3]), (b[0], b[3]));
        assert_ne!((a[1], a[2]), (b[1], b[2]));
    }
    #[test]
    fn nco_trim_runs_a_few_ppm_slow() {
        let image = crate::nco::Image::for_j413_rate(NCO_HZ).unwrap();
        let [div, inc1, inc2, _] = image.words();
        let rate = crate::nco::readback_j413(div, inc1, inc2).unwrap();
        assert_eq!(rate.exact_hz(), Some(NCO_HZ as u64));
        let ppm = (BCLK_HZ - NCO_HZ) as f64 * 1e6 / BCLK_HZ as f64;
        assert!((4.0..5.0).contains(&ppm));
    }
}
