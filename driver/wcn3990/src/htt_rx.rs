//! ath10k HTT set-up and receive ring for a 64-bit (WCN3990) target, Linux
//! v6.12 (adc218676eef) htt.c/htt_tx.c/htt_rx.c: the frag-desc bank, RX ring
//! and v2 aggregation messages ath10k_htt_setup sends after the version
//! exchange, the host RX ring (64-bit buffer addresses, firmware alloc index),
//! and the in-order paddr indication (full reorder offload) that hands filled
//! buffers back. `tools/check-source.py` compiles the real generators and the
//! wcn3990 descriptor; `examples/source-vectors.rs` compares.
use crate::{Error, Result, copy_engine::Arena, le16, le32, le64};
use alloc::{vec, vec::Vec};

/// htt.h enum htt_h2t_msg_type.
pub const H2T_RX_RING_CFG: u8 = 2;
pub const H2T_AGGR_CFG: u8 = 5;
pub const H2T_FRAG_DESC_BANK_CFG: u8 = 6;
/// enum htt_tlv_t2h_msg_type.
pub const T2H_VERSION_CONF: u8 = 0x0;
pub const T2H_RX_IND: u8 = 0x1;
pub const T2H_RX_IN_ORD_PADDR_IND: u8 = 0x12;
/// sizeof(struct htt_msdu_ext_desc_64), HTT_FRAG_DESC_BANK_MAX, TARGET_TLV_NUM_MSDU_DESC.
pub const MSDU_EXT_DESC_BYTES: usize = 72;
const BANK_MAX: usize = 4;
pub const MAX_PENDING_TX: u32 = 1024 + 32;
/// HTT_RX_RING_SIZE (= _MAX), HTT_RX_BUF_SIZE, HTT_RX_DESC_ALIGN.
pub const RING_SIZE: u32 = 2048;
const RING_MASK: u32 = RING_SIZE - 1;
const _: () = assert!(RING_SIZE.is_power_of_two() && RING_SIZE >= 128);
/// wcn3990 hw_params rx_ring_fill_level: HTT_RX_RING_FILL_LEVEL_DUAL_MAC
/// (ring size - 1). The firmware asserted in htt_tgt_rx_host_idx_read with 64
/// of 2048 posted (results/oneplus-6/port-20261111/wlan-scan-3/).
pub const FILL_LEVEL: usize = RING_SIZE as usize - 1;
pub const BUF_SIZE: usize = 2048;
pub const DESC_ALIGN: usize = 8;
/// sizeof(struct htt_rx_desc_v2) and its attention word (wcn3990_rx_desc_ops).
pub const RX_DESC_BYTES: usize = 0x168;
const ATTENTION: usize = 4;
pub const ATTENTION_MSDU_DONE: u32 = 1 << 31;
pub const ATTENTION_MGMT_TYPE: u32 = 1 << 8;
/// ath10k_rx_desc_wcn3990_get_offsets, in 4-byte units: mac80211 header,
/// msdu payload, ppdu start/end, mpdu start/end, msdu start/end, attention, frag info.
pub const DESC_OFFSETS: [u16; 10] = [0x4a, 0x5a, 0x1b, 0x25, 0x04, 0x1a, 0x07, 0x0c, 0x01, 0x02];
/// rx_msdu_start_common.info1 (msdu_start word 0x07, third word) and its
/// RX_MSDU_START_INFO1_DECAP_FORMAT field (enum rx_msdu_decap_format).
const MSDU_START_INFO1: usize = DESC_OFFSETS[6] as usize * 4 + 8;
pub const DECAP_RAW: u8 = 0;
pub const DECAP_NATIVE_WIFI: u8 = 1;
pub const DECAP_ETHERNET2_DIX: u8 = 2;
pub const DECAP_8023_SNAP_LLC: u8 = 3;
/// enum rx_attention_flags bits ath10k drops or reports on.
pub const ATTENTION_MCAST_BCAST: u32 = 1 << 2;
pub const ATTENTION_MPDU_LENGTH_ERR: u32 = 1 << 27;
pub const ATTENTION_TKIP_MIC_ERR: u32 = 1 << 28;
pub const ATTENTION_DECRYPT_ERR: u32 = 1 << 29;
pub const ATTENTION_FCS_ERR: u32 = 1 << 30;
/// rx_ppdu_start.rssi_comb (after rssi_chains[4][4]).
const RSSI_COMB: usize = DESC_OFFSETS[2] as usize * 4 + 16;
/// All HTT_RX_RING_FLAGS_*, as ath10k_htt_send_rx_ring_cfg_64 sets them (MGMT_RX is 1 << 13).
pub const RING_FLAGS: u16 = 0xffff;
pub const IN_ORD_OFFLOAD: u8 = 0x20;
const IN_ORD_DESC_BYTES: usize = 12;

/// ath10k_htt_send_frag_desc_bank_cfg_64: one bank of max_num_pending_tx
/// descriptors, no queue state (no peer flow control).
pub fn frag_desc_bank(bank: u64) -> Vec<u8> {
    let mut b = vec![H2T_FRAG_DESC_BANK_CFG, 0, 1, MSDU_EXT_DESC_BYTES as u8];
    for i in 0..BANK_MAX {
        b.extend_from_slice(&(if i == 0 { bank } else { 0 }).to_le_bytes());
    }
    for i in 0..BANK_MAX {
        let max = if i == 0 { (MAX_PENDING_TX - 1) as u16 } else { 0 };
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&max.to_le_bytes());
    }
    // q_state: paddr 0, peers 0, tids 0, record size 1, multiplier 0, pad.
    b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
    b
}
/// ath10k_htt_send_rx_ring_cfg_64 with one ring.
pub fn rx_ring_cfg(alloc_index: u64, ring: u64, fw_index: u16) -> Vec<u8> {
    let mut b = vec![H2T_RX_RING_CFG, 1, 0, 0];
    b.extend_from_slice(&alloc_index.to_le_bytes());
    b.extend_from_slice(&ring.to_le_bytes());
    for v in [RING_SIZE as u16, BUF_SIZE as u16, RING_FLAGS, fw_index] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for v in DESC_OFFSETS {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}
/// ath10k_htt_h2t_aggr_cfg_msg_v2 with ath10k's defaults (64 A-MPDU, 3 A-MSDU).
pub fn aggr_cfg() -> Vec<u8> {
    vec![H2T_AGGR_CFG, 64, 3, 0]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InOrdMsdu {
    pub paddr: u64,
    pub len: u16,
    pub fw_desc: u8,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InOrd {
    pub info: u8,
    pub peer: u16,
    pub vdev: u8,
    pub msdus: Vec<InOrdMsdu>,
}
/// HTT_T2H_MSG_TYPE_RX_IN_ORD_PADDR_IND (htt_resp_hdr + htt_rx_in_ord_ind + descs64).
pub fn parse_in_ord(payload: &[u8]) -> Result<InOrd> {
    if payload.len() < 8 || payload[0] != T2H_RX_IN_ORD_PADDR_IND {
        return Err(Error::Length);
    }
    let count = le16(&payload[6..8])? as usize;
    let descs = payload.get(8..8 + count * IN_ORD_DESC_BYTES).ok_or(Error::Length)?;
    let mut msdus = Vec::with_capacity(count);
    for d in descs.chunks_exact(IN_ORD_DESC_BYTES) {
        msdus.push(InOrdMsdu { paddr: le64(&d[..8])?, len: le16(&d[8..10])?, fw_desc: d[10] });
    }
    Ok(InOrd { info: payload[1], peer: le16(&payload[2..4])?, vdev: payload[4], msdus })
}

/// The host RX ring in one arena: alloc index word, 2048 64-bit buffer
/// addresses, and a pool of posted buffers (__ath10k_htt_rx_ring_fill_n).
pub struct RxRing {
    index_offset: usize,
    ring_offset: usize,
    /// Arena offset of each pool buffer, and whether the firmware owns it.
    pool: Vec<(usize, bool)>,
    /// Device address of the arena the ring was filled in. The RX ring config
    /// and every pop use this, never another arena's base: wlan-scan-5 sent
    /// the CE arena's 0x10000000 as the index pointer and the firmware asserted
    /// in htt_tgt_rx_host_idx_read (results/oneplus-6/port-20261111/wlan-scan-5/).
    iova: Option<u64>,
}
impl RxRing {
    pub fn new(index_offset: usize, ring_offset: usize, buffers_offset: usize, count: usize, arena_len: usize) -> Result<Self> {
        if index_offset % 4 != 0
            || ring_offset % 8 != 0
            || buffers_offset % DESC_ALIGN != 0
            || ring_offset + RING_SIZE as usize * 8 > buffers_offset
            || buffers_offset + count * BUF_SIZE > arena_len
            || count == 0
            || count > FILL_LEVEL
        {
            return Err(Error::Range);
        }
        Ok(Self {
            index_offset,
            ring_offset,
            pool: (0..count).map(|i| (buffers_offset + i * BUF_SIZE, false)).collect(),
            iova: None,
        })
    }
    /// A ring a previous run of the owner filled in the same arena at `iova`: every buffer is posted (a pop
    /// re-posts at once), and the alloc index is in the arena.
    pub fn adopt(index_offset: usize, ring_offset: usize, buffers_offset: usize, count: usize, arena_len: usize, iova: u64) -> Result<Self> {
        let mut ring = Self::new(index_offset, ring_offset, buffers_offset, count, arena_len)?;
        ring.pool.iter_mut().for_each(|(_, owned)| *owned = true);
        ring.iova = Some(iova);
        Ok(ring)
    }
    /// Device address of the alloc index word (fw_idx_shadow_reg_paddr), once filled.
    pub fn alloc_index_address(&self) -> Result<u64> {
        Ok(self.iova.ok_or(Error::Uncertain)? + self.index_offset as u64)
    }
    /// Device address of the ring of buffer addresses (rx_ring_base_paddr), once filled.
    pub fn ring_address(&self) -> Result<u64> {
        Ok(self.iova.ok_or(Error::Uncertain)? + self.ring_offset as u64)
    }
    /// ath10k_htt_send_rx_ring_cfg_64 for this ring, from the arena it was filled in.
    pub fn config(&self, fw_index: u16) -> Result<Vec<u8>> {
        Ok(rx_ring_cfg(self.alloc_index_address()?, self.ring_address()?, fw_index))
    }
    fn same_arena(&self, arena: &impl Arena) -> Result<()> {
        if self.iova != Some(arena.iova()) {
            return Err(Error::Correlation);
        }
        Ok(())
    }
    fn index(&self, arena: &mut impl Arena) -> Result<u32> {
        let mut b = [0; 4];
        arena.read(self.index_offset, &mut b);
        let i = u32::from_le_bytes(b);
        if i > RING_MASK {
            return Err(Error::Range);
        }
        Ok(i)
    }
    fn post(&mut self, arena: &mut impl Arena, slot: usize) -> Result<()> {
        let at = self.index(arena)?;
        let (offset, owned) = &mut self.pool[slot];
        if *owned {
            return Err(Error::Duplicate);
        }
        // Clear the attention word, publish the address, then the index.
        arena.write(*offset + ATTENTION, &[0; 4]);
        let address = arena.iova() + *offset as u64;
        arena.write(self.ring_offset + at as usize * 8, &address.to_le_bytes());
        arena.write(self.index_offset, &((at + 1) & RING_MASK).to_le_bytes());
        *owned = true;
        Ok(())
    }
    /// Initial fill of every pool buffer (ath10k_htt_rx_ring_refill). Returns
    /// the alloc index afterwards, which ath10k_htt_send_rx_ring_cfg_64 sends
    /// as fw_idx_init_val (it reads *alloc_idx.vaddr after the refill).
    pub fn fill(&mut self, arena: &mut impl Arena) -> Result<u16> {
        if self.iova.is_some() || self.pool.last().is_none_or(|(o, _)| o + BUF_SIZE > arena.len()) {
            return Err(Error::Range);
        }
        self.iova = Some(arena.iova());
        arena.write(self.index_offset, &0u32.to_le_bytes());
        for slot in 0..self.pool.len() {
            self.post(arena, slot)?;
        }
        Ok(self.index(arena)? as u16)
    }
    /// ath10k_htt_rx_pop_paddr64_list for one MSDU: the frame after the rx
    /// descriptor, its attention flags and combined RSSI; the buffer is re-posted.
    pub fn pop(&mut self, arena: &mut impl Arena, msdu: InOrdMsdu) -> Result<(Vec<u8>, u32, u8)> {
        self.same_arena(arena)?;
        let base = arena.iova();
        let slot = self
            .pool
            .iter()
            .position(|(o, owned)| *owned && base + *o as u64 == msdu.paddr)
            .ok_or(Error::Correlation)?;
        let offset = self.pool[slot].0;
        if RX_DESC_BYTES + msdu.len as usize > BUF_SIZE {
            return Err(Error::Length);
        }
        let mut word = [0; 4];
        arena.read(offset + ATTENTION, &mut word);
        let attention = le32(&word)?;
        let mut rssi = [0; 1];
        arena.read(offset + RSSI_COMB, &mut rssi);
        let mut frame = vec![0; msdu.len as usize];
        arena.read(offset + RX_DESC_BYTES, &mut frame);
        self.pool[slot].1 = false;
        self.post(arena, slot)?;
        if attention & ATTENTION_MSDU_DONE == 0 {
            return Err(Error::Uncertain);
        }
        Ok((frame, attention, rssi[0]))
    }
    /// As `pop`, also returning the rx descriptor's decap format.
    pub fn pop_desc(&mut self, arena: &mut impl Arena, msdu: InOrdMsdu) -> Result<(Vec<u8>, RxInfo)> {
        let base = arena.iova();
        let offset = self
            .pool
            .iter()
            .find(|(o, owned)| *owned && base + *o as u64 == msdu.paddr)
            .map(|(o, _)| *o)
            .ok_or(Error::Correlation)?;
        let mut info1 = [0; 4];
        arena.read(offset + MSDU_START_INFO1, &mut info1);
        let decap = ((le32(&info1)? >> 8) & 3) as u8;
        let (frame, attention, rssi_comb) = self.pop(arena, msdu)?;
        Ok((frame, RxInfo { attention, rssi_comb, decap }))
    }
    /// ath10k_htt_rx_h_rx_offload for one MSDU of an offloaded in-order
    /// indication: no rx descriptor, a 7-byte htt_rx_offload_msdu header
    /// (msdu_len, peer_id, vdev_id, tid, fw_desc) at the buffer start, then
    /// the frame. The buffer is re-posted.
    pub fn pop_offload(&mut self, arena: &mut impl Arena, msdu: InOrdMsdu) -> Result<OffloadFrame> {
        self.same_arena(arena)?;
        let base = arena.iova();
        let slot = self
            .pool
            .iter()
            .position(|(o, owned)| *owned && base + *o as u64 == msdu.paddr)
            .ok_or(Error::Correlation)?;
        let offset = self.pool[slot].0;
        let mut h = [0; OFFLOAD_HEADER];
        arena.read(offset, &mut h);
        let len = le16(&h[0..2])? as usize;
        let ok = OFFLOAD_HEADER + len <= BUF_SIZE;
        let mut frame = vec![0; if ok { len } else { 0 }];
        arena.read(offset + OFFLOAD_HEADER, &mut frame);
        self.pool[slot].1 = false;
        self.post(arena, slot)?;
        if !ok {
            return Err(Error::Length);
        }
        Ok(OffloadFrame { peer: le16(&h[2..4])?, vdev: h[4], tid: h[5], frame })
    }
}
/// What the rx descriptor says about one MSDU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RxInfo {
    pub attention: u32,
    pub rssi_comb: u8,
    pub decap: u8,
}
/// sizeof(struct htt_rx_offload_msdu) without its payload.
pub const OFFLOAD_HEADER: usize = 7;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OffloadFrame {
    pub peer: u16,
    pub vdev: u8,
    pub tid: u8,
    pub frame: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Mem(Vec<u8>);
    impl Arena for Mem {
        fn iova(&self) -> u64 {
            0x1200_0000
        }
        fn len(&self) -> usize {
            self.0.len()
        }
        fn read(&mut self, o: usize, out: &mut [u8]) {
            out.copy_from_slice(&self.0[o..o + out.len()]);
        }
        fn write(&mut self, o: usize, b: &[u8]) {
            self.0[o..o + b.len()].copy_from_slice(b);
        }
    }
    #[test]
    fn ring_fill_pop_and_repost() {
        let mut m = Mem(vec![0xa5; 256 << 10]);
        let mut r = RxRing::new(0, 0x1000, 0x18000, 4, m.len()).unwrap();
        assert_eq!(r.fill(&mut m).unwrap(), 4, "fw_idx_init_val is the index after the fill");
        assert_eq!(u32::from_le_bytes(m.0[..4].try_into().unwrap()), 4);
        let first = u64::from_le_bytes(m.0[0x1000..0x1008].try_into().unwrap());
        assert_eq!(first, 0x1201_8000);
        assert_eq!(&m.0[0x18000 + 4..0x18000 + 8], &[0; 4], "attention cleared");
        // The firmware fills buffer 1: attention done + mgmt, RSSI 40, a frame.
        let b1 = 0x18000 + BUF_SIZE;
        m.0[b1 + 4..b1 + 8].copy_from_slice(&(ATTENTION_MSDU_DONE | ATTENTION_MGMT_TYPE).to_le_bytes());
        m.0[b1 + RSSI_COMB] = 40;
        m.0[b1 + RX_DESC_BYTES..b1 + RX_DESC_BYTES + 3].copy_from_slice(b"abc");
        m.0[b1 + 36..b1 + 40].copy_from_slice(&0x0000_0100u32.to_le_bytes());
        let (frame, info) = r.pop_desc(&mut m, InOrdMsdu { paddr: 0x1200_0000 + b1 as u64, len: 3, fw_desc: 0 }).unwrap();
        let (attention, rssi) = (info.attention, info.rssi_comb);
        assert_eq!(info.decap, DECAP_NATIVE_WIFI);
        assert_eq!((frame.as_slice(), attention & ATTENTION_MGMT_TYPE != 0, rssi), (&b"abc"[..], true, 40));
        // Re-posted at the next ring index.
        assert_eq!(u32::from_le_bytes(m.0[..4].try_into().unwrap()), 5);
        assert_eq!(u64::from_le_bytes(m.0[0x1000 + 32..0x1000 + 40].try_into().unwrap()), 0x1200_0000 + b1 as u64);
        // An address the host never posted, or one not yet done, is refused.
        assert_eq!(r.pop(&mut m, InOrdMsdu { paddr: 0x1234, len: 3, fw_desc: 0 }), Err(Error::Correlation));
        assert_eq!(r.pop(&mut m, InOrdMsdu { paddr: 0x1201_8000, len: 3, fw_desc: 0 }), Err(Error::Uncertain));
        assert!(RxRing::new(0, 0x1000, 0x1000, 4, 1 << 20).is_err());
    }
    /// What the host publishes to htt_tgt_rx_host_idx_read, checked the way a
    /// power-of-two ring reader must: the ring length in the config is a power
    /// of two, every published index is below it, the initial index is the
    /// ath10k fill level (size - 1) and equals fw_idx_init_val, and the count
    /// of posted buffers never exceeds size - 1 through many pop/re-post wraps.
    #[test]
    fn published_index_stays_inside_a_power_of_two_ring() {
        const BUFFERS: usize = 0x18000;
        let len = (BUFFERS + FILL_LEVEL * BUF_SIZE).next_multiple_of(4096);
        let mut m = Mem(vec![0; len]);
        let mut r = RxRing::new(0, 0x1000, BUFFERS, FILL_LEVEL, len).unwrap();
        assert!(RxRing::new(0, 0x1000, BUFFERS, FILL_LEVEL + 1, len + BUF_SIZE).is_err(), "a full ring is refused");
        let fw_index = r.fill(&mut m).unwrap();
        let read = |m: &Mem| u32::from_le_bytes(m.0[..4].try_into().unwrap());
        assert_eq!((fw_index as usize, read(&m) as usize), (FILL_LEVEL, FILL_LEVEL));
        let cfg = rx_ring_cfg(0x1200_0000, 0x1200_1000, fw_index);
        let ring_len = u16::from_le_bytes([cfg[20], cfg[21]]);
        let init = u16::from_le_bytes([cfg[26], cfg[27]]);
        assert!(ring_len.is_power_of_two() && u32::from(ring_len) == RING_SIZE);
        assert!(init < ring_len && usize::from(init) == FILL_LEVEL);
        // Entries [0, size-1) hold distinct posted buffers; the slot at the index is unused.
        let mut seen = alloc::collections::BTreeSet::new();
        for i in 0..FILL_LEVEL {
            let a = u64::from_le_bytes(m.0[0x1000 + i * 8..0x1000 + i * 8 + 8].try_into().unwrap());
            assert!(seen.insert(a) && a >= 0x1201_8000);
        }
        // Firmware hands buffers back in any order; each re-post advances the index modulo the ring.
        for n in 0..3 * RING_SIZE as usize {
            let slot = (n * 7) % FILL_LEVEL;
            let at = BUFFERS + slot * BUF_SIZE;
            m.0[at + 4..at + 8].copy_from_slice(&ATTENTION_MSDU_DONE.to_le_bytes());
            r.pop(&mut m, InOrdMsdu { paddr: 0x1200_0000 + at as u64, len: 24, fw_desc: 0 }).unwrap();
            let idx = read(&m);
            assert!(idx < RING_SIZE);
            assert_eq!(idx as usize, (FILL_LEVEL + n + 1) % RING_SIZE as usize);
        }
    }
    /// An arena at a given device address (the CE arena and the HTT area are
    /// separate mappings).
    struct At(u64, Mem);
    impl Arena for At {
        fn iova(&self) -> u64 {
            self.0
        }
        fn len(&self) -> usize {
            self.1.len()
        }
        fn read(&mut self, o: usize, out: &mut [u8]) {
            self.1.read(o, out)
        }
        fn write(&mut self, o: usize, b: &[u8]) {
            self.1.write(o, b)
        }
    }
    #[test]
    fn ring_config_points_into_the_htt_mapping_it_was_filled_in() {
        const HTT: u64 = 0x1200_0000;
        let mut htt = At(HTT, Mem(vec![0; 0x18000 + 8 * BUF_SIZE]));
        let mut ce = At(0x1000_0000, Mem(vec![0; 0x18000 + 8 * BUF_SIZE]));
        let mut r = RxRing::new(0, 0x1000, 0x18000, 8, htt.len()).unwrap();
        assert_eq!(r.config(8), Err(Error::Uncertain), "no config before the fill");
        let fw_index = r.fill(&mut htt).unwrap();
        let cfg = r.config(fw_index).unwrap();
        let word = |at: usize| u64::from_le_bytes(cfg[at..at + 8].try_into().unwrap());
        let (index_ptr, ring_base) = (word(4), word(12));
        assert_eq!((index_ptr, ring_base), (HTT, HTT + 0x1000));
        // What the device finds at those addresses through the HTT mapping.
        let mut at = |address: u64, n: usize| {
            let mut b = vec![0; n];
            htt.read((address - HTT) as usize, &mut b);
            b
        };
        assert_eq!(at(index_ptr, 4), 8u32.to_le_bytes(), "the index the config announces");
        assert_eq!(at(ring_base, 8), (HTT + 0x18000).to_le_bytes(), "first posted buffer");
        assert_eq!(u16::from_le_bytes([cfg[26], cfg[27]]), 8);
        // A pop through the CE arena (same offsets, other base) is refused.
        let m = InOrdMsdu { paddr: HTT + 0x18000, len: 3, fw_desc: 0 };
        assert_eq!(r.pop(&mut ce, m), Err(Error::Correlation));
        assert!(r.fill(&mut htt).is_err(), "filled once");
    }
    #[test]
    fn offloaded_msdu_has_a_short_header_instead_of_the_descriptor() {
        let mut m = Mem(vec![0; 256 << 10]);
        let mut r = RxRing::new(0, 0x1000, 0x18000, 4, m.len()).unwrap();
        r.fill(&mut m).unwrap();
        let b = 0x18000 + BUF_SIZE;
        m.0[b..b + 7].copy_from_slice(&[5, 0, 22, 0, 0, 0, 0]);
        m.0[b + 7..b + 12].copy_from_slice(b"hello");
        let f = r.pop_offload(&mut m, InOrdMsdu { paddr: 0x1200_0000 + b as u64, len: 0, fw_desc: 0 }).unwrap();
        assert_eq!((f.peer, f.vdev, f.frame.as_slice()), (22, 0, &b"hello"[..]));
        m.0[b..b + 2].copy_from_slice(&0xffffu16.to_le_bytes());
        assert_eq!(r.pop_offload(&mut m, InOrdMsdu { paddr: 0x1200_0000 + b as u64, len: 0, fw_desc: 0 }), Err(Error::Length));
    }
    #[test]
    fn in_order_indication_parses_64_bit_descriptors() {
        let mut p = vec![T2H_RX_IN_ORD_PADDR_IND, IN_ORD_OFFLOAD, 7, 0, 1, 0, 2, 0];
        for (a, l) in [(0x1201_8000u64, 100u16), (0x1201_8800, 60)] {
            p.extend_from_slice(&a.to_le_bytes());
            p.extend_from_slice(&l.to_le_bytes());
            p.extend_from_slice(&[0, 0]);
        }
        let i = parse_in_ord(&p).unwrap();
        assert_eq!((i.info, i.peer, i.vdev, i.msdus.len(), i.msdus[1].len), (0x20, 7, 1, 2, 60));
        assert_eq!(parse_in_ord(&p[..p.len() - 1]), Err(Error::Length));
    }
}
