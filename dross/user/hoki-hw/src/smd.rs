// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted Qualcomm SMEM v11 (`$TOC`) + SMD channel transport
//! and RPM-over-SMD regulator client for Fossil Gen 6 (`hoki`, SDM429W).
//!
//! Layout matches `drivers/soc/qcom/smem.c` and `drivers/rpmsg/qcom_smd.c` in
//! Fossil's `kernel-msm-fossil-cw` kernel:
//! - SMEM base: `0x8630_0000` (1 MiB, `$TOC` at `+0x0ff000`)
//! - APPS <-> ADSP: SMD edge 1, remote_pid 2, APCS IPC `0x0b01_1008` bit 8 (`apr_audio_svc`)
//! - APPS <-> RPM:  SMD edge 15, RPM MSG RAM `0x0006_0000`, APCS IPC `0x0b01_1008` bit 0 (`rpm_requests`)

extern crate alloc;
use alloc::vec::Vec;

pub const SMEM_SIZE: usize = 0x0010_0000;
pub const SMEM_TOC_OFF: usize = SMEM_SIZE - 4096;
pub const SMEM_TOC_MAGIC: u32 = 0x434f_5424; // "$TOC"
pub const SMEM_PART_MAGIC: u32 = 0x5452_5024; // "$PRT"
pub const SMEM_PRIVATE_CANARY: u16 = 0xa5a5;
pub const SMEM_GLOBAL_TOC_OFF: usize = 0x00d0; // after proc_comm[4] + version[32] + 4 u32s
pub const SMEM_ITEM_COUNT: usize = 512;

pub const SMEM_HOST_APPS: u16 = 0;
pub const SMEM_HOST_ADSP: u16 = 2;
pub const SMEM_HOST_GLOBAL: u16 = 0xfffe;

pub const SMD_EDGE_ADSP: u32 = 1;
pub const SMD_EDGE_RPM: u32 = 15;

pub const APCS_IPC_ADSP_BIT: u32 = 1 << 8;
pub const APCS_IPC_RPM_BIT: u32 = 1 << 0;

// SMD SMEM item tables (qcom_smd.c: smem_items[2]).
const SMD_TABLES: [(u16, u16, u16); 2] = [
    (13, 14, 338),   // (alloc_tbl_id, info_base_id, fifo_base_id)
    (266, 138, 202),
];
const SMD_ALLOC_TBL_SIZE: usize = 64;
const SMD_ALLOC_ENTRY_BYTES: usize = 32;
pub const SMD_PKT_HDR_BYTES: usize = 20;

pub const SMD_STATE_CLOSED: u32 = 0;
pub const SMD_STATE_OPENING: u32 = 1;
pub const SMD_STATE_OPENED: u32 = 2;
pub const SMD_STATE_FLUSHING: u32 = 3;
pub const SMD_STATE_CLOSING: u32 = 4;

pub trait SmemAccess {
    fn read32(&self, offset: usize) -> u32;
    fn write32(&mut self, offset: usize, value: u32);
    fn read8(&self, offset: usize) -> u8;
    fn write8(&mut self, offset: usize, value: u8);
    fn ring_ipc(&mut self, bit: u32);
    fn fence(&self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmemSlice {
    pub offset: usize,
    pub size: usize,
}

/// Look up an SMEM item in either the private `(APPS, remote_host)` partition
/// or the legacy global SMEM TOC (`SMEM_GLOBAL_TOC_OFF`).
pub fn smem_get<S: SmemAccess>(smem: &S, remote_host: u16, item: u16) -> Option<SmemSlice> {
    // 1. Check SMEM $TOC private partition for (APPS, remote_host).
    if smem.read32(SMEM_TOC_OFF) == SMEM_TOC_MAGIC {
        let count = smem.read32(SMEM_TOC_OFF + 8).min(32) as usize;
        for i in 0..count {
            let e = SMEM_TOC_OFF + 32 + i * 32;
            let p_off = smem.read32(e) as usize;
            let p_size = smem.read32(e + 4) as usize;
            let hosts = smem.read32(e + 12);
            let h0 = (hosts & 0xffff) as u16;
            let h1 = (hosts >> 16) as u16;
            let matches = (h0 == SMEM_HOST_APPS && h1 == remote_host)
                || (h0 == remote_host && h1 == SMEM_HOST_APPS);
            if matches && p_size >= 32 && p_off + p_size <= SMEM_SIZE {
                if let Some(found) = smem_get_private(smem, p_off, p_size, item) {
                    return Some(found);
                }
            }
        }
    }
    // 2. Fall back to legacy global SMEM TOC (used for global / RPM items).
    if (item as usize) < SMEM_ITEM_COUNT {
        let e = SMEM_GLOBAL_TOC_OFF + (item as usize) * 16;
        let allocated = smem.read32(e);
        let off = smem.read32(e + 4) as usize;
        let size = smem.read32(e + 8) as usize;
        let aux = smem.read32(e + 12) & 0xffff_fffc;
        if allocated != 0 && aux == 0 && size > 0 && off + size <= SMEM_SIZE {
            return Some(SmemSlice { offset: off, size });
        }
    }
    None
}

fn smem_get_private<S: SmemAccess>(
    smem: &S,
    part_off: usize,
    part_size: usize,
    want_item: u16,
) -> Option<SmemSlice> {
    if smem.read32(part_off) != SMEM_PART_MAGIC {
        return None;
    }
    let free_uncached = smem.read32(part_off + 12) as usize;
    let limit = part_off + free_uncached.min(part_size);
    let mut cur = part_off + 32; // sizeof(smem_partition_header) == 32
    while cur + 16 <= limit {
        let w0 = smem.read32(cur);
        let canary = (w0 & 0xffff) as u16;
        let item = (w0 >> 16) as u16;
        if canary != SMEM_PRIVATE_CANARY {
            break;
        }
        let size = smem.read32(cur + 4) as usize;
        let w2 = smem.read32(cur + 8);
        let pad_data = (w2 & 0xffff) as usize;
        let pad_hdr = (w2 >> 16) as usize;
        let data_off = cur + 16 + pad_hdr;
        let next = data_off.saturating_add(size);
        if next > limit || next <= cur {
            break;
        }
        if item == want_item {
            return Some(SmemSlice {
                offset: data_off,
                size: size.saturating_sub(pad_data),
            });
        }
        cur = next;
    }
    None
}

/// Discovered SMD channel metadata inside SMEM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmdChannel {
    pub info_off: usize,
    pub word_aligned: bool,
    pub tx_fifo_off: usize,
    pub rx_fifo_off: usize,
    pub fifo_size: usize,
    pub ipc_bit: u32,
    pub is_packet: bool,
    pending_pkt_len: usize,
}

impl SmdChannel {
    /// Scan the SMD allocation tables for `want_name` on `edge` (e.g., `"apr_audio_svc"` on edge 1).
    pub fn find<S: SmemAccess>(
        smem: &S,
        remote_host: u16,
        edge: u32,
        ipc_bit: u32,
        want_name: &str,
    ) -> Option<Self> {
        for &(tbl_id, info_base, fifo_base) in &SMD_TABLES {
            let Some(tbl) = smem_get(smem, remote_host, tbl_id) else {
                continue;
            };
            let count = (tbl.size / SMD_ALLOC_ENTRY_BYTES).min(SMD_ALLOC_TBL_SIZE);
            for i in 0..count {
                let e = tbl.offset + i * SMD_ALLOC_ENTRY_BYTES;
                let mut name = [0u8; 20];
                for (j, b) in name.iter_mut().enumerate() {
                    *b = smem.read8(e + j);
                }
                let nlen = name.iter().position(|&b| b == 0).unwrap_or(20);
                if nlen == 0 {
                    continue;
                }
                let cid = smem.read32(e + 20);
                let flags = smem.read32(e + 24);
                let ref_count = smem.read32(e + 28);
                if ref_count == 0 || (flags & 0xff) != edge {
                    continue;
                }
                if &name[..nlen] != want_name.as_bytes() {
                    continue;
                }
                let info = smem_get(smem, remote_host, info_base + cid as u16)?;
                let fifo = smem_get(smem, remote_host, fifo_base + cid as u16)?;
                let word_aligned = match info.size {
                    88 => true,  // 2 * sizeof(smd_channel_info_word) (11 * u32 = 44)
                    40 => false, // 2 * sizeof(smd_channel_info) (20 bytes)
                    _ => return None,
                };
                let half = fifo.size / 2;
                if half < 64 {
                    return None;
                }
                return Some(Self {
                    info_off: info.offset,
                    word_aligned,
                    tx_fifo_off: fifo.offset,
                    rx_fifo_off: fifo.offset + half,
                    fifo_size: half,
                    ipc_bit,
                    is_packet: (flags & (1 << 9)) != 0 || (flags & (1 << 8)) == 0,
                    pending_pkt_len: 0,
                });
            }
        }
        None
    }

    fn info_stride(&self) -> usize {
        if self.word_aligned { 44 } else { 20 }
    }

    fn rx_info_off(&self) -> usize {
        self.info_off + self.info_stride()
    }

    fn read_state<S: SmemAccess>(&self, smem: &S, base: usize) -> u32 {
        smem.read32(base)
    }

    fn write_state<S: SmemAccess>(&self, smem: &mut S, base: usize, val: u32) {
        smem.write32(base, val);
    }

    fn read_tail<S: SmemAccess>(&self, smem: &S, base: usize) -> u32 {
        smem.read32(base + if self.word_aligned { 36 } else { 12 })
    }

    fn write_tail<S: SmemAccess>(&self, smem: &mut S, base: usize, val: u32) {
        smem.write32(base + if self.word_aligned { 36 } else { 12 }, val);
    }

    fn read_head<S: SmemAccess>(&self, smem: &S, base: usize) -> u32 {
        smem.read32(base + if self.word_aligned { 40 } else { 16 })
    }

    fn write_head<S: SmemAccess>(&self, smem: &mut S, base: usize, val: u32) {
        smem.write32(base + if self.word_aligned { 40 } else { 16 }, val);
    }

    fn write_flag<S: SmemAccess>(&self, smem: &mut S, base: usize, idx: usize, val: u8) {
        if self.word_aligned {
            smem.write32(base + 4 + idx * 4, val as u32);
        } else {
            smem.write8(base + 4 + idx, val);
        }
    }

    pub fn tx_state<S: SmemAccess>(&self, smem: &S) -> u32 {
        self.read_state(smem, self.info_off)
    }

    pub fn rx_state<S: SmemAccess>(&self, smem: &S) -> u32 {
        self.read_state(smem, self.rx_info_off())
    }

    /// Perform APPS-side SMD channel open handshake.
    pub fn open<S: SmemAccess>(&mut self, smem: &mut S) {
        // Note: word-aligned struct layout:
        // [0]=state, [4]=fDSR, [8]=fCTS, [12]=fCD, [16]=fRI, [20]=fHEAD, [24]=fTAIL, [28]=fSTATE, [32]=fBLOCKREADINTR, [36]=tail, [40]=head?
        // Wait: sizeof(smd_channel_info_word) = 11 * 4 = 44 bytes! Let's fix stride below!
        let tx = self.info_off;
        self.write_tail(smem, tx, 0);
        self.write_head(smem, tx, 0);
        // fDSR(0)=1, fCTS(1)=1, fCD(2)=1, fRI(3)=0, fHEAD(4)=0, fTAIL(5)=0, fSTATE(6)=1, fBLOCKREADINTR(7)=0
        self.write_flag(smem, tx, 0, 1);
        self.write_flag(smem, tx, 1, 1);
        self.write_flag(smem, tx, 2, 1);
        self.write_flag(smem, tx, 3, 0);
        self.write_flag(smem, tx, 4, 0);
        self.write_flag(smem, tx, 5, 0);
        self.write_flag(smem, tx, 6, 1);
        self.write_flag(smem, tx, 7, 0);
        self.write_state(smem, tx, SMD_STATE_OPENING);
        smem.fence();
        smem.ring_ipc(self.ipc_bit);
    }

    /// Advance open handshake once remote moves to OPENING or OPENED; returns true when OPENED.
    pub fn step_open<S: SmemAccess>(&mut self, smem: &mut S) -> bool {
        let r = self.rx_state(smem);
        let l = self.tx_state(smem);
        if (r == SMD_STATE_OPENING || r == SMD_STATE_OPENED) && l != SMD_STATE_OPENED {
            let tx = self.info_off;
            self.write_flag(smem, tx, 6, 1); // fSTATE
            self.write_state(smem, tx, SMD_STATE_OPENED);
            smem.fence();
            smem.ring_ipc(self.ipc_bit);
        }
        self.tx_state(smem) == SMD_STATE_OPENED && self.rx_state(smem) == SMD_STATE_OPENED
    }

    pub fn close<S: SmemAccess>(&mut self, smem: &mut S) {
        let tx = self.info_off;
        self.write_flag(smem, tx, 0, 0);
        self.write_flag(smem, tx, 1, 0);
        self.write_flag(smem, tx, 2, 0);
        self.write_flag(smem, tx, 6, 1);
        self.write_state(smem, tx, SMD_STATE_CLOSED);
        smem.fence();
        smem.ring_ipc(self.ipc_bit);
    }

    fn tx_free<S: SmemAccess>(&self, smem: &S) -> usize {
        let head = (self.read_head(smem, self.info_off) as usize) % self.fifo_size;
        let tail = (self.read_tail(smem, self.info_off) as usize) % self.fifo_size;
        let used = (head + self.fifo_size - tail) % self.fifo_size;
        self.fifo_size.saturating_sub(used + 4)
    }

    fn rx_avail<S: SmemAccess>(&self, smem: &S) -> usize {
        let rx = self.rx_info_off();
        let head = (self.read_head(smem, rx) as usize) % self.fifo_size;
        let tail = (self.read_tail(smem, rx) as usize) % self.fifo_size;
        (head + self.fifo_size - tail) % self.fifo_size
    }

    fn write_tx_bytes<S: SmemAccess>(&self, smem: &mut S, head: &mut usize, data: &[u8]) {
        for &b in data {
            smem.write8(self.tx_fifo_off + *head, b);
            *head = (*head + 1) % self.fifo_size;
        }
    }

    fn read_rx_bytes<S: SmemAccess>(&self, smem: &S, tail: &mut usize, out: &mut [u8]) {
        for b in out.iter_mut() {
            *b = smem.read8(self.rx_fifo_off + *tail);
            *tail = (*tail + 1) % self.fifo_size;
        }
    }

    /// Send one SMD packet (20-byte header + payload) and ring the remote IPC doorbell.
    pub fn send_packet<S: SmemAccess>(&mut self, smem: &mut S, payload: &[u8]) -> bool {
        let total = if self.is_packet {
            SMD_PKT_HDR_BYTES + payload.len()
        } else {
            payload.len()
        };
        if total > self.tx_free(smem) {
            return false;
        }
        let mut head = (self.read_head(smem, self.info_off) as usize) % self.fifo_size;
        if self.is_packet {
            let mut hdr = [0u8; SMD_PKT_HDR_BYTES];
            hdr[0..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            self.write_tx_bytes(smem, &mut head, &hdr);
        }
        self.write_tx_bytes(smem, &mut head, payload);
        smem.fence();
        self.write_head(smem, self.info_off, head as u32);
        self.write_flag(smem, self.info_off, 4, 1); // fHEAD
        smem.fence();
        smem.ring_ipc(self.ipc_bit);
        true
    }

    /// Receive one SMD packet if available.
    pub fn recv_packet<S: SmemAccess>(&mut self, smem: &mut S) -> Option<Vec<u8>> {
        let rx = self.rx_info_off();
        let avail = self.rx_avail(smem);
        if avail == 0 {
            return None;
        }
        let mut tail = (self.read_tail(smem, rx) as usize) % self.fifo_size;
        if !self.is_packet {
            let mut out = alloc::vec![0u8; avail];
            self.read_rx_bytes(smem, &mut tail, &mut out);
            smem.fence();
            self.write_tail(smem, rx, tail as u32);
            self.write_flag(smem, self.info_off, 5, 1); // fTAIL
            smem.fence();
            smem.ring_ipc(self.ipc_bit);
            return Some(out);
        }
        if self.pending_pkt_len == 0 {
            if avail < SMD_PKT_HDR_BYTES {
                return None;
            }
            let mut hdr = [0u8; SMD_PKT_HDR_BYTES];
            self.read_rx_bytes(smem, &mut tail, &mut hdr);
            let len = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
            smem.fence();
            self.write_tail(smem, rx, tail as u32);
            if len == 0 || len > self.fifo_size {
                return None;
            }
            self.pending_pkt_len = len;
        }
        let need = self.pending_pkt_len;
        if self.rx_avail(smem) < need {
            return None;
        }
        let mut tail = (self.read_tail(smem, rx) as usize) % self.fifo_size;
        let mut out = alloc::vec![0u8; need];
        self.read_rx_bytes(smem, &mut tail, &mut out);
        self.pending_pkt_len = 0;
        smem.fence();
        self.write_tail(smem, rx, tail as u32);
        self.write_flag(smem, rx, 4, 0); // clear rx fHEAD
        self.write_flag(smem, self.info_off, 5, 1); // set tx fTAIL
        smem.fence();
        smem.ring_ipc(self.ipc_bit);
        Some(out)
    }
}

/// Build a Qualcomm RPM-over-SMD request packet enabling PM660 LDO9 (`ldoa` #9, 1.8 V) for `msm_dig_codec`.
pub fn build_rpm_ldo_enable_packet(msg_id: u32, rsc_id: u32, uv: u32) -> [u8; 52] {
    // RPM SMD packet: [type="req\0", len=44] + [msg_id, set=0(active), rsc_type="ldoa", rsc_id, data_len=24]
    // + KVPs: ("swen", 4, 1) + ("uV\0\0", 4, uv)
    let mut pkt = [0u8; 52];
    pkt[0..4].copy_from_slice(b"req\0");
    pkt[4..8].copy_from_slice(&44u32.to_le_bytes());
    pkt[8..12].copy_from_slice(&msg_id.to_le_bytes());
    pkt[12..16].copy_from_slice(&0u32.to_le_bytes()); // RPM_ACTIVE_SET
    pkt[16..20].copy_from_slice(b"ldoa");
    pkt[20..24].copy_from_slice(&rsc_id.to_le_bytes());
    pkt[24..28].copy_from_slice(&24u32.to_le_bytes());
    // KVP 1: swen = 1 (enable)
    pkt[28..32].copy_from_slice(b"swen");
    pkt[32..36].copy_from_slice(&4u32.to_le_bytes());
    pkt[36..40].copy_from_slice(&1u32.to_le_bytes());
    // KVP 2: uV = uv (e.g. 1_800_000)
    pkt[40..44].copy_from_slice(b"uV\0\0");
    pkt[44..48].copy_from_slice(&4u32.to_le_bytes());
    pkt[48..52].copy_from_slice(&uv.to_le_bytes());
    pkt
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeSmem {
        mem: Vec<u8>,
        doorbells: Vec<u32>,
    }

    impl FakeSmem {
        fn new() -> Self {
            Self {
                mem: alloc::vec![0u8; SMEM_SIZE],
                doorbells: Vec::new(),
            }
        }
    }

    impl SmemAccess for FakeSmem {
        fn read32(&self, offset: usize) -> u32 {
            u32::from_le_bytes(self.mem[offset..offset + 4].try_into().unwrap())
        }
        fn write32(&mut self, offset: usize, value: u32) {
            self.mem[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        fn read8(&self, offset: usize) -> u8 {
            self.mem[offset]
        }
        fn write8(&mut self, offset: usize, value: u8) {
            self.mem[offset] = value;
        }
        fn ring_ipc(&mut self, bit: u32) {
            self.doorbells.push(bit);
        }
        fn fence(&self) {}
    }

    #[test]
    fn finds_private_partition_item_and_exchanges_smd_packet() {
        let mut smem = FakeSmem::new();
        // $TOC with 1 partition: hosts=(0, 2) at 0x70000 size 0x20000
        smem.write32(SMEM_TOC_OFF, SMEM_TOC_MAGIC);
        smem.write32(SMEM_TOC_OFF + 4, 1);
        smem.write32(SMEM_TOC_OFF + 8, 1);
        let e = SMEM_TOC_OFF + 32;
        smem.write32(e, 0x70000);
        smem.write32(e + 4, 0x20000);
        smem.write32(e + 12, (SMEM_HOST_ADSP as u32) << 16);

        // Partition header at 0x70000
        let p = 0x70000;
        smem.write32(p, SMEM_PART_MAGIC);
        smem.write32(p + 12, 0x4000);

        // Item 13 (alloc table, 32B) -> apr_audio_svc cid=0 edge=1 packet=1
        let i1 = p + 32;
        smem.write32(i1, (SMEM_PRIVATE_CANARY as u32) | (13 << 16));
        smem.write32(i1 + 4, 32);
        let tbl = i1 + 16;
        for (idx, &b) in b"apr_audio_svc".iter().enumerate() {
            smem.write8(tbl + idx, b);
        }
        smem.write32(tbl + 20, 0); // cid=0
        smem.write32(tbl + 24, SMD_EDGE_ADSP | (1 << 9));
        smem.write32(tbl + 28, 1); // ref_count=1

        // Item 14 (channel info, 40 bytes = 2 * byte-aligned)
        let i2 = tbl + 32;
        smem.write32(i2, (SMEM_PRIVATE_CANARY as u32) | (14 << 16));
        smem.write32(i2 + 4, 40);

        // Item 338 (fifo, 256 bytes = 128 TX + 128 RX)
        let i3 = i2 + 16 + 40;
        smem.write32(i3, (SMEM_PRIVATE_CANARY as u32) | (338 << 16));
        smem.write32(i3 + 4, 256);

        let mut ch = SmdChannel::find(&smem, SMEM_HOST_ADSP, SMD_EDGE_ADSP, APCS_IPC_ADSP_BIT, "apr_audio_svc")
            .expect("channel found");
        ch.open(&mut smem);
        assert_eq!(ch.tx_state(&smem), SMD_STATE_OPENING);
        // Remote moves to OPENED
        smem.write32(ch.rx_info_off(), SMD_STATE_OPENED);
        assert!(ch.step_open(&mut smem));
        assert!(ch.send_packet(&mut smem, b"HELLO"));
        assert_eq!(*smem.doorbells.last().unwrap(), APCS_IPC_ADSP_BIT);
    }
}
