// SPDX-License-Identifier: GPL-2.0-only
//! Fixed ASM command payloads for the OnePlus 6 capture routes. There is no
//! transport, mapping authority or hardware switch here. Configuration is not
//! evidence of capture. A live caller must first hold the independent cutoff
//! and visible-input lease and later confirm the graph and DMA are stopped.
use crate::{Error, Result, apr::Header};
use core::ops::Range;

/// Session 2, stream 1; never reuse speaker session 1.
pub const PORT: u16 = 0x0201;
pub const OPEN_READ: u32 = 0x10db4;
pub const SET_ENCODER: u32 = 0x10c10;
pub const READ: u32 = 0x10dac;
pub const READ_DONE: u32 = 0x10d9a;
/// R11 afe_param_id_slimbus_cfg in an in-band AFE_PORT_CMD_SET_PARAM_V2.
/// AFE device 1 = enum 0, shared WCD TX0 channel 128. Config only: a
/// separate start and active bus channel are required to deliver any data.
pub fn bottom_afe_config(token:u32)->Result<[u8;72]>{
 let mut p=[0;72];Header::encode_command(crate::afe::SET_PARAM_V2,token,72,&mut p)?;
 let b=&mut p[20..];b[..2].copy_from_slice(&0x4001u16.to_le_bytes());b[2..4].copy_from_slice(&36u16.to_le_bytes());
 for (o,v) in [(16,0x1020cu32),(20,0x10212),(28,1),(48,48_000)]{b[o..o+4].copy_from_slice(&v.to_le_bytes())}
 b[24]=24;b[34]=16;b[38]=1;b[40]=128;Ok(p)
}
/// No generic port/opcode: start or stop only the qualified bottom TX interface.
pub fn bottom_afe_run(token:u32,start:bool)->Result<[u8;24]>{let mut p=[0;24];Header::encode_command(if start{0x100e5}else{0x100e6},token,24,&mut p)?;p[20..22].copy_from_slice(&0x4001u16.to_le_bytes());Ok(p)}
const ASM: u8 = 7;
// Enchilada q6asmdai apps_smmu SID 0x1821. q6asm-dai.c puts its low
// nibble above the 32-bit IOVA for *both* playback and capture buffers.
const ADDRESS_UPPER: u32 = crate::tone::ADDRESS_UPPER;

#[derive(Clone, Copy)]
pub enum Source {
    BuiltIn,
    HandsFree,
}
impl Source {
    /// Stock codec backend uses 48 kHz; HFP requests 16 kHz from ASM
    /// regardless of whether its *backend* is narrowband or wideband.
    pub fn rate(self) -> u32 {
        match self {
            Self::BuiltIn => 48_000,
            Self::HandsFree => 16_000,
        }
    }
    /// One 20 ms period of mono s16, not an utterance-sized DMA window.
    pub fn period_bytes(self) -> u32 {
        self.rate() / 50 * 2
    }
    pub fn encoder(self) -> [u8; 36] {
        let mut p = [0; 36];
        p[..4].copy_from_slice(&0x10da3u32.to_le_bytes());
        p[4..8].copy_from_slice(&28u32.to_le_bytes());
        p[12..16].copy_from_slice(&20u32.to_le_bytes());
        p[16..18].copy_from_slice(&1u16.to_le_bytes());
        p[18..20].copy_from_slice(&16u16.to_le_bytes());
        p[20..24].copy_from_slice(&self.rate().to_le_bytes());
        p[24] = 1; // signed little-endian
        p[28] = 3; // PCM_CHANNEL_FC (mono)
        p
    }
}
pub fn open() -> [u8; 20] {
    let mut p = [0; 20]; // device matrix, legacy stream, no metadata
    p[8..12].copy_from_slice(&0x10c68u32.to_le_bytes());
    p[12..16].copy_from_slice(&0x10da5u32.to_le_bytes());
    p[16] = 16;
    p
}
/// Wire description only. Mapping ownership, cache maintenance, exclusive
/// non-reused APR token and the lease deadline belong to the caller. Require
/// it to move this value into completion, not select a DMA slice by DSP input.
pub struct Period {
    addr: u32,
    handle: u32,
    seq: u32,
    len: u32,
}
impl Period {
    pub fn new(s: Source, addr: u32, handle: u32, seq: u32) -> Result<Self> {
        let len = s.period_bytes();
        if addr == 0 || addr % 32 != 0 || addr.checked_add(len).is_none() || handle == 0 || seq == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self { addr, handle, seq, len })
    }
    pub fn read(&self) -> [u8; 20] {
        let mut p = [0; 20];
        for (i, v) in [self.addr, ADDRESS_UPPER, self.handle, self.len, self.seq].into_iter().enumerate() {
            p[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        p
    }
    /// Format the read and bind its one completion to this token and period.
    /// The session owner must allocate non-reused tokens and hold the mapped
    /// DMA window. This is a wire codec, not a transport or a capture grant.
    pub fn request(self, token: u32) -> Result<([u8; 40], PendingRead)> {
        let mut packet = [0; 40];
        Header::encode_service_command::<ASM>(READ, token, 40, &mut packet)?;
        packet[6..8].copy_from_slice(&PORT.to_le_bytes());
        packet[10..12].copy_from_slice(&PORT.to_le_bytes());
        packet[20..].copy_from_slice(&self.read());
        Ok((packet, PendingRead { token, period: self }))
    }
    fn complete(self, payload: &[u8]) -> Result<Range<usize>> {
        if payload.len() != 44 {
            return Err(Error::Malformed);
        }
        let w = |n: usize| u32::from_le_bytes(payload[n * 4..n * 4 + 4].try_into().unwrap());
        if w(0) != 0 {
            return Err(Error::Dsp(w(0)));
        }
        if w(1) != self.addr
            || w(2) != ADDRESS_UPPER
            || w(3) != self.handle
            || w(10) != self.seq
            || w(8) & 0x7fff_ffff != 0
            || w(9) == 0
        {
            return Err(Error::Malformed);
        }
        let (bytes, offset) = (w(4), w(5));
        let end = offset.checked_add(bytes).ok_or(Error::Malformed)?;
        if (offset | bytes) & 1 != 0 || bytes == 0 || end > self.len {
            return Err(Error::Malformed);
        }
        Ok(offset as usize..end as usize)
    }
}
/// Consumed on any completion attempt. A malformed, stale or misdirected event
/// yields no slice. Only the owner of the still-live lease and known mapping
/// may invalidate its DMA cache and use this range after a successful match.
pub struct PendingRead {
    token: u32,
    period: Period,
}
impl PendingRead {
    pub fn complete(self, packet: &[u8]) -> Result<Range<usize>> {
        let h = Header::parse(packet)?;
        if h.message_type != 0
            || h.source_service != ASM
            || h.destination_service != ASM
            || h.source_domain != 4
            || h.destination_domain != 5
            || h.source_port != PORT
            || h.destination_port != PORT
            || h.token != self.token
            || h.opcode != READ_DONE
        {
            return Err(Error::Malformed);
        }
        self.period.complete(h.payload(packet))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn period() -> Period {
        Period::new(Source::HandsFree, 0x10000, 7, 1).unwrap()
    }
    fn done() -> [u8; 44] {
        let mut b = [0; 44];
        for (i, v) in [0u32, 0x10000, ADDRESS_UPPER, 7, 636, 4, 0, 0, 0x80000000, 1, 1].into_iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes())
        }
        b
    }
    #[test]
    fn full_event_binds_both_endpoints_and_one_request() {
        let (cmd, pending) = period().request(37).unwrap();
        assert!(period().request(0).is_err());
        assert_eq!(cmd[..20], [0x50, 2, 40, 0, 7, 5, 1, 2, 7, 4, 1, 2, 37, 0, 0, 0, 0xac, 0x0d, 1, 0]);
        let mut event = [0u8; 64];
        event[..20].copy_from_slice(&[0x50, 0, 64, 0, 7, 4, 1, 2, 7, 5, 1, 2, 37, 0, 0, 0, 0x9a, 0x0d, 1, 0]);
        event[20..].copy_from_slice(&done());
        assert_eq!(pending.complete(&event), Ok(4..640));
        for i in 1..20 {
            let mut bad = event;
            bad[i] ^= 1;
            assert!(period().request(37).unwrap().1.complete(&bad).is_err());
        }
    }
    #[test]
    fn bounded_to_owned_period() {
        assert_eq!(period().complete(&done()), Ok(4..640));
        assert_eq!(Source::BuiltIn.period_bytes(), 1920);
    }
    #[test]
    fn malformed_stale_and_oversize_give_no_slice() {
        for (i, v) in [
            (0, 1u32),
            (1, 0x12000),
            (2, 0),
            (3, 3),
            (4, 639),
            (4, 638),
            (4, 0),
            (5, 3),
            (5, 0xfffffffe),
            (8, 0x40000000),
            (9, 0),
            (10, 2),
        ] {
            let mut b = done();
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            assert!(period().complete(&b).is_err());
        }
        assert!(period().complete(&done()[..40]).is_err());
    }
}
