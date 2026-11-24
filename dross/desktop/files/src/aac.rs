//! Decode raw MP4 AAC-LC access units to audiod's 48 kHz stereo PCM.
use alloc::vec::Vec;
use oscar_aac_decoder::{AudioSpecificConfig, FRAME_LEN, SAMPLE_RATES};

const OUTPUT_RATE: usize = 48_000;

pub struct Decoder {
    codec: oscar_aac_decoder::Decoder,
    planes: Vec<Vec<f32>>,
    // Source position in 1/48000 of a source sample, continuous between packets.
    phase: usize,
}

impl Decoder {
    pub fn new(asc: &[u8]) -> Option<Self> {
        if asc.len() > 256 {
            return None;
        }
        let config = AudioSpecificConfig::parse(asc).ok()?;
        if config.sbr
            || config.ps
            || !matches!(config.channel_config, 1 | 2)
            || !SAMPLE_RATES.contains(&config.sample_rate)
        {
            return None;
        }
        let codec = oscar_aac_decoder::Decoder::from_config(config).ok()?;
        Some(Self {
            codec,
            planes: Vec::new(),
            phase: 0,
        })
    }

    pub fn rate(&self) -> u32 {
        self.codec.sample_rate()
    }

    pub fn pending(&self) -> bool {
        !self.planes.is_empty()
    }

    pub fn decode(&mut self, access_unit: &[u8]) -> Option<()> {
        if self.pending() || access_unit.is_empty() || access_unit.len() > 8192 {
            return None;
        }
        let planes = self.codec.decode(access_unit).ok()?;
        if self.codec.sbr()
            || planes.len() != self.codec.channels()
            || planes.iter().any(|plane| plane.len() != FRAME_LEN)
        {
            return None;
        }
        self.planes = planes;
        Some(())
    }

    /// Trim an edit-list prefix in source frames from the pending packet.
    pub fn skip_frames(&mut self, source_frames: usize) {
        if self.pending() {
            self.phase += source_frames.min(FRAME_LEN) * OUTPUT_RATE;
            self.finish_packet();
        }
    }

    /// Fill the output without advancing. The caller can retry a short or busy audio write.
    pub fn pcm(&self, bytes: &mut [u8]) -> usize {
        let Some(left) = self.planes.first() else {
            return 0;
        };
        let right = self.planes.last().unwrap_or(left);
        let mut phase = self.phase;
        let mut count = 0;
        for sample in bytes.chunks_exact_mut(4) {
            let index = phase / OUTPUT_RATE;
            if index >= FRAME_LEN {
                break;
            }
            sample[..2].copy_from_slice(&s16(left[index]).to_le_bytes());
            sample[2..].copy_from_slice(&s16(right[index]).to_le_bytes());
            phase += self.rate() as usize;
            count += 1;
        }
        count
    }

    pub fn advance(&mut self, output_frames: usize) {
        if self.pending() {
            let rate = self.rate() as usize;
            let remaining = (FRAME_LEN * OUTPUT_RATE - self.phase).div_ceil(rate);
            self.phase += output_frames.min(remaining) * rate;
            self.finish_packet();
        }
    }

    fn finish_packet(&mut self) {
        let boundary = FRAME_LEN * OUTPUT_RATE;
        if self.phase >= boundary {
            self.phase -= boundary;
            self.planes.clear();
        }
    }

    pub fn reset(&mut self) {
        self.codec.reset();
        self.phase = 0;
        self.planes.clear();
    }
}

fn s16(value: f32) -> i16 {
    let scaled = value * 32768.0;
    (scaled + 0.5f32.copysign(scaled)) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    // AAC-LC silent raw_data_blocks, mono SCE and stereo CPE at 44.1 kHz.
    const MONO: &[u8] = &[0x01, 0x18, 0x20, 0x07];
    const STEREO: &[u8] = &[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];

    #[test]
    fn resampling_preserves_phase_and_busy_audio_writes_retry_the_same_pcm() {
        for (asc, packet) in [([0x12, 0x08], MONO), ([0x12, 0x10], STEREO)] {
            let mut dec = Decoder::new(&asc).unwrap();
            let mut total = 0;
            let mut first = [0xff; 248];
            let mut retry = [0xff; 248];
            for _ in 0..6 {
                dec.decode(packet).unwrap();
                assert!(dec.decode(packet).is_none());
                while dec.pending() {
                    let n = dec.pcm(&mut first);
                    assert!(n > 0);
                    assert_eq!(n, dec.pcm(&mut retry));
                    assert_eq!(first[..n * 4], retry[..n * 4]);
                    assert!(first[..n * 4].iter().all(|&v| v == 0));
                    let accepted = n.min(31);
                    dec.advance(accepted);
                    total += accepted;
                }
            }
            assert_eq!(total, (6 * FRAME_LEN * OUTPUT_RATE).div_ceil(44100));
            dec.reset();
            dec.decode(packet).unwrap();
            dec.skip_frames(FRAME_LEN);
            assert!(!dec.pending());
            dec.decode(packet).unwrap();
            dec.skip_frames(FRAME_LEN - 2);
            assert_eq!(dec.pcm(&mut first), 3);
        }
    }

    #[test]
    fn rejects_unsupported_channel_layout_or_malformed_packet() {
        assert!(Decoder::new(&[]).is_none());
        assert!(Decoder::new(&[0x12, 0x30]).is_none()); // 5.1
        assert!(Decoder::new(&[0x12, 0x14]).is_none()); // 960-frame flag
        let mut dec = Decoder::new(&[0x11, 0x90]).unwrap();
        assert_eq!(dec.rate(), 48_000);
        assert!(dec.decode(&[0xff]).is_none());
        assert!(!dec.pending());
    }
}
