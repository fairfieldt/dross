//! ath10k WMI-TLV start-up messages (Linux v6.12 wmi-tlv.c/wmi-tlv.h/wmi.h,
//! adc218676eef): the service ready event, the init command with its resource
//! configuration and host memory chunks, and the ready event.
//! `tools/check-source.py` compiles the real ath10k_wmi_tlv_op_gen_init with the
//! WCN3990 values and the constants below; `examples/source-vectors.rs` compares.
use crate::{Error, Result, le16, le32};
use alloc::vec::Vec;

/// wmi.h WMI_CMD_HDR_CMD_ID_MASK.
pub const CMD_ID_MASK: u32 = 0x00ff_ffff;
pub const INIT_CMDID: u32 = 0x1;
pub const SERVICE_READY_EVENTID: u32 = 0x1;
pub const READY_EVENTID: u32 = 0x2;
pub mod tag {
    pub const ARRAY_UINT32: u16 = 0x10;
    pub const ARRAY_STRUCT: u16 = 0x12;
    pub const SERVICE_READY_EVENT: u16 = 0x20;
    pub const HAL_REG_CAPABILITIES: u16 = 0x21;
    pub const WLAN_HOST_MEM_REQ: u16 = 0x22;
    pub const READY_EVENT: u16 = 0x23;
    pub const INIT_CMD: u16 = 0x4a;
    pub const RESOURCE_CONFIG: u16 = 0x4b;
    pub const WLAN_HOST_MEMORY_CHUNK: u16 = 0x4c;
}
/// wmi-tlv.c WMI_TLV_ABI_VER0, VER1, VER_NS0..3.
pub const ABI: [u32; 6] = [0x0100_0000, 53, 0x5f41_4351, 0x0000_4c4d, 0, 0];
/// enum wmi_tlv_service positions used by the init command.
pub const SERVICE_RX_FULL_REORDER: u32 = 65;
pub const SERVICE_TX_DATA_MGMT_ACK_RSSI: u32 = 174;
pub const SERVICE_SUPPORT_EXTEND_ADDRESS: u32 = 179;
pub const MAX_SERVICE: u32 = 128;
pub const MAX_EXT_SERVICE: u32 = 256;
pub const SVC_RDY_EV_BYTES: usize = 104;
pub const HAL_REG_BYTES: usize = 36;
pub const MEM_REQ_BYTES: usize = 16;
pub const RDY_EV_BYTES: usize = 36;
pub const MAX_MEM_REQS: usize = 16;
pub const NUM_UNITS_IS_NUM_VDEVS: u32 = 1;
pub const NUM_UNITS_IS_NUM_PEERS: u32 = 2;
pub const NUM_UNITS_IS_NUM_ACTIVE_PEERS: u32 = 4;
/// hw.h TARGET_TLV_NUM_VDEVS / TARGET_TLV_NUM_PEERS (max_num_vdevs, max_num_peers).
pub const NUM_VDEVS: u32 = 4;
pub const NUM_PEERS: u32 = 33;
/// WCN3990 hw_params and TLV firmware features for the resource configuration.
const HL_NUM_PEERS: u32 = 33;
const HL_AST_SKID_LIMIT: u32 = 16;
const HL_NUM_WDS_ENTRIES: u32 = 2;
const NUM_MSDU_DESC: u32 = 1024 + 32;
const NUM_WOW_PATTERNS: u32 = 22;
const NUM_TDLS_VDEVS: u32 = 1;
const RX_DECAP_NATIVE_WIFI: u32 = 1;
const FLAG_MGMT_BUNDLE_TX_COMPL: u32 = 1 << 9;
const RSRC_CFG_FLAG_TX_ACK_RSSI: u32 = 1 << 18;

/// ath10k_wmi_cmd_send_nowait: command header, then the TLV body.
pub fn command(id: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (id & CMD_ID_MASK).to_le_bytes().to_vec();
    b.extend_from_slice(body);
    b
}
/// ath10k_wmi_tlv_op_rx: event id and body.
pub fn event(bytes: &[u8]) -> Result<(u32, &[u8])> {
    let id = le32(bytes.get(..4).ok_or(Error::Length)?)? & CMD_ID_MASK;
    Ok((id, &bytes[4..]))
}
/// ath10k_wmi_tlv_iter: (tag, value) pairs; a short or overlong TLV refuses all.
pub fn tlvs(mut bytes: &[u8]) -> Result<Vec<(u16, &[u8])>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        if bytes.len() < 4 {
            return Err(Error::Length);
        }
        let len = le16(&bytes[..2])? as usize;
        let tag = le16(&bytes[2..4])?;
        let value = bytes.get(4..4 + len).ok_or(Error::Length)?;
        out.push((tag, value));
        bytes = &bytes[4 + len..];
    }
    Ok(out)
}
fn word(b: &[u8], index: usize) -> Result<u32> {
    le32(b.get(index * 4..index * 4 + 4).ok_or(Error::Length)?)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemReq {
    pub req_id: u32,
    pub unit_size: u32,
    pub num_unit_info: u32,
    pub num_units: u32,
}
impl MemReq {
    /// ath10k_wmi_event_service_ready_work's unit count (no peer caching).
    pub fn units(&self) -> u32 {
        if self.num_unit_info & (NUM_UNITS_IS_NUM_ACTIVE_PEERS | NUM_UNITS_IS_NUM_PEERS) != 0 {
            NUM_PEERS + 1
        } else if self.num_unit_info & NUM_UNITS_IS_NUM_VDEVS != 0 {
            NUM_VDEVS + 1
        } else {
            self.num_units
        }
    }
    /// ath10k_wmi_alloc_chunk pool size: units * round_up(unit_size, 4).
    pub fn bytes(&self) -> Result<u32> {
        self.units().checked_mul(self.unit_size.checked_add(3).ok_or(Error::Range)? & !3).ok_or(Error::Range)
    }
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServiceReady {
    pub fw_build: u32,
    pub abi: [u32; 6],
    pub phy_capability: u32,
    pub num_rf_chains: u32,
    pub ht_cap: u32,
    pub vht_cap: u32,
    pub sys_cap_info: u32,
    pub num_mem_reqs: u32,
    pub max_num_scan_chans: u32,
    pub eeprom_rd: u32,
    pub channels: [u32; 4],
    pub services: Vec<u32>,
    pub mem_reqs: Vec<MemReq>,
}
impl ServiceReady {
    /// wmi-tlv.h SVCMAP over the service ready bitmap: WMI_SERVICE_IS_ENABLED
    /// (4 bits per word, `len` in bytes) or WMI_TLV_EXT_SERVICE_IS_ENABLED.
    pub fn enabled(&self, id: u32, len: u32) -> bool {
        let bit = |w: usize, b: u32| self.services.get(w).is_some_and(|v| v & (1 << b) != 0);
        (id < len && bit((id / 4) as usize, id % 4))
            || (id < MAX_EXT_SERVICE && id >= len && bit(((id - len) / 32) as usize, (id - len) % 32))
    }
    fn map_len(&self) -> u32 {
        (self.services.len() * 4) as u32
    }
    pub fn rx_full_reorder(&self) -> bool {
        self.enabled(SERVICE_RX_FULL_REORDER, self.map_len())
    }
    pub fn tx_ack_rssi(&self) -> bool {
        self.enabled(SERVICE_TX_DATA_MGMT_ACK_RSSI, MAX_SERVICE)
    }
    pub fn extend_address(&self) -> bool {
        self.enabled(SERVICE_SUPPORT_EXTEND_ADDRESS, MAX_SERVICE)
    }
}
/// ath10k_wmi_tlv_op_pull_svc_rdy_ev, including the ABI check.
pub fn service_ready(body: &[u8]) -> Result<ServiceReady> {
    let (mut ev, mut reg, mut bmap, mut mem) = (None, None, None, None);
    for (tag, value) in tlvs(body)? {
        match tag {
            tag::SERVICE_READY_EVENT => ev = Some(value),
            tag::HAL_REG_CAPABILITIES => reg = Some(value),
            tag::ARRAY_STRUCT => mem = Some(value),
            tag::ARRAY_UINT32 if bmap.is_none() => bmap = Some(value),
            _ => {}
        }
    }
    let (Some(ev), Some(reg), Some(bmap), Some(mem)) = (ev, reg, bmap, mem) else {
        return Err(Error::Missing);
    };
    if ev.len() < SVC_RDY_EV_BYTES || reg.len() < HAL_REG_BYTES || bmap.len() % 4 != 0 {
        return Err(Error::Length);
    }
    let mut abi = [0; 6];
    for (i, v) in abi.iter_mut().enumerate() {
        *v = word(ev, 1 + i)?;
    }
    if [abi[0], abi[2], abi[3], abi[4], abi[5]] != [ABI[0], ABI[2], ABI[3], ABI[4], ABI[5]] {
        return Err(Error::Unsupported);
    }
    let mut mem_reqs = Vec::new();
    for (tag, value) in tlvs(mem)? {
        if tag != tag::WLAN_HOST_MEM_REQ || value.len() < MEM_REQ_BYTES {
            return Err(Error::Malformed);
        }
        if mem_reqs.len() == MAX_MEM_REQS {
            return Err(Error::Range);
        }
        mem_reqs.push(MemReq { req_id: word(value, 0)?, unit_size: word(value, 1)?, num_unit_info: word(value, 2)?, num_units: word(value, 3)? });
    }
    let num_mem_reqs = word(ev, 20)?;
    if num_mem_reqs as usize > mem_reqs.len() {
        return Err(Error::Range);
    }
    mem_reqs.truncate(num_mem_reqs as usize);
    Ok(ServiceReady {
        fw_build: word(ev, 0)?,
        abi,
        phy_capability: word(ev, 7)?,
        num_rf_chains: word(ev, 9)?,
        ht_cap: word(ev, 10)?,
        vht_cap: word(ev, 11)?,
        sys_cap_info: word(ev, 15)?,
        num_mem_reqs,
        max_num_scan_chans: word(ev, 21)?,
        eeprom_rd: word(reg, 0)?,
        channels: [word(reg, 5)?, word(reg, 6)?, word(reg, 7)?, word(reg, 8)?],
        services: bmap.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        mem_reqs,
    })
}
/// One allocated host memory chunk: request ID, device address, bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Chunk {
    pub req_id: u32,
    pub address: u64,
    pub bytes: u32,
}
fn tlv(out: &mut Vec<u8>, tag: u16, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(value);
}
/// ath10k_wmi_tlv_op_gen_init body for WCN3990 (TLV firmware, hw_params HL values).
pub fn init(svc: &ServiceReady, chunks: &[Chunk]) -> Result<Vec<u8>> {
    if chunks.len() > MAX_MEM_REQS {
        return Err(Error::Range);
    }
    let mut cmd = Vec::new();
    for v in ABI {
        cmd.extend_from_slice(&v.to_le_bytes());
    }
    cmd.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    let reorder = svc.rx_full_reorder();
    let mut host_capab = FLAG_MGMT_BUNDLE_TX_COMPL;
    if svc.tx_ack_rssi() {
        host_capab |= RSRC_CFG_FLAG_TX_ACK_RSSI;
    }
    let cfg: [u32; 44] = [
        NUM_VDEVS,
        HL_NUM_PEERS,
        if reorder { NUM_VDEVS } else { 0 },
        if reorder { NUM_VDEVS } else { 0 },
        2,
        HL_NUM_PEERS * 2,
        HL_AST_SKID_LIMIT,
        0x7,
        0x7,
        0x64,
        0x64,
        0x64,
        0x28,
        RX_DECAP_NATIVE_WIFI,
        4,
        NUM_VDEVS,
        NUM_VDEVS,
        8,
        0,
        0,
        0,
        0x400,
        HL_NUM_WDS_ENTRIES,
        0,
        0,
        0,
        0,
        2,
        NUM_MSDU_DESC,
        2,
        NUM_TDLS_VDEVS,
        0x20,
        2,
        5,
        NUM_WOW_PATTERNS,
        6,
        0,
        1,
        1,
        0,
        0,
        0,
        0,
        host_capab,
    ];
    let mut out = Vec::new();
    tlv(&mut out, tag::INIT_CMD, &cmd);
    let mut c = Vec::new();
    for v in cfg {
        c.extend_from_slice(&v.to_le_bytes());
    }
    tlv(&mut out, tag::RESOURCE_CONFIG, &c);
    let mut array = Vec::new();
    for chunk in chunks {
        let high = if svc.extend_address() { (chunk.address >> 32) as u32 } else { 0 };
        let mut v = Vec::new();
        for w in [chunk.req_id, chunk.address as u32, chunk.bytes, high] {
            v.extend_from_slice(&w.to_le_bytes());
        }
        tlv(&mut array, tag::WLAN_HOST_MEMORY_CHUNK, &v);
    }
    tlv(&mut out, tag::ARRAY_STRUCT, &array);
    Ok(out)
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Ready {
    pub sw_version: u32,
    pub abi_version: u32,
    pub mac: [u8; 6],
    pub status: u32,
}
/// ath10k_wmi_tlv_op_pull_rdy_ev.
pub fn ready(body: &[u8]) -> Result<Ready> {
    let ev = tlvs(body)?
        .into_iter()
        .find(|(t, _)| *t == tag::READY_EVENT)
        .map(|(_, v)| v)
        .ok_or(Error::Missing)?;
    if ev.len() < RDY_EV_BYTES {
        return Err(Error::Length);
    }
    let mut mac = [0; 6];
    mac.copy_from_slice(&ev[24..30]);
    Ok(Ready { sw_version: word(ev, 0)?, abi_version: word(ev, 1)?, mac, status: word(ev, 8)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn svc_event(services: &[u32], reqs: &[MemReq]) -> Vec<u8> {
        let mut ev = vec![0u8; SVC_RDY_EV_BYTES];
        ev[..4].copy_from_slice(&0x1234u32.to_le_bytes());
        for (i, v) in ABI.iter().enumerate() {
            ev[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        ev[36..40].copy_from_slice(&2u32.to_le_bytes());
        ev[80..84].copy_from_slice(&(reqs.len() as u32).to_le_bytes());
        let mut reg = vec![0u8; HAL_REG_BYTES];
        reg[..4].copy_from_slice(&0x3au32.to_le_bytes());
        reg[20..24].copy_from_slice(&2412u32.to_le_bytes());
        let mut bmap = Vec::new();
        for s in services {
            bmap.extend_from_slice(&s.to_le_bytes());
        }
        let mut mem = Vec::new();
        for r in reqs {
            let mut v = Vec::new();
            for w in [r.req_id, r.unit_size, r.num_unit_info, r.num_units] {
                v.extend_from_slice(&w.to_le_bytes());
            }
            tlv(&mut mem, tag::WLAN_HOST_MEM_REQ, &v);
        }
        let mut out = Vec::new();
        tlv(&mut out, tag::SERVICE_READY_EVENT, &ev);
        tlv(&mut out, tag::HAL_REG_CAPABILITIES, &reg);
        tlv(&mut out, tag::ARRAY_UINT32, &bmap);
        tlv(&mut out, tag::ARRAY_STRUCT, &mem);
        tlv(&mut out, tag::ARRAY_UINT32, &[1, 2, 3, 4]);
        out
    }
    #[test]
    fn service_ready_fields_bitmap_and_memory_requests() {
        let mut services = vec![0u32; 32];
        services[16] = 1 << 1; // RX_FULL_REORDER: word 65 / 4, bit 65 % 4.
        services[1] = 1 << 14; // ext rule for 174 with len 128: word (174 - 128) / 32, bit 14.
        let reqs = [
            MemReq { req_id: 3, unit_size: 5, num_unit_info: NUM_UNITS_IS_NUM_PEERS, num_units: 0 },
            MemReq { req_id: 4, unit_size: 64, num_unit_info: 0, num_units: 3 },
        ];
        let s = service_ready(&svc_event(&services, &reqs)).unwrap();
        assert_eq!((s.fw_build, s.num_rf_chains, s.eeprom_rd, s.channels[0]), (0x1234, 2, 0x3a, 2412));
        assert!(s.rx_full_reorder() && s.tx_ack_rssi() && !s.extend_address());
        assert_eq!(s.mem_reqs, reqs);
        assert_eq!((s.mem_reqs[0].units(), s.mem_reqs[0].bytes()), (34, Ok(34 * 8)));
        assert_eq!(s.mem_reqs[1].bytes(), Ok(192));
        // A wrong ABI namespace is refused, as ath10k returns -EOPNOTSUPP.
        let mut bad = svc_event(&services, &[]);
        bad[4 + 4 * 3] ^= 1;
        assert_eq!(service_ready(&bad), Err(Error::Unsupported));
        let truncated = svc_event(&services, &[]);
        assert_eq!(service_ready(&truncated[..truncated.len() - 3]), Err(Error::Length));
    }
    #[test]
    fn init_and_ready_frames() {
        let s = service_ready(&svc_event(&[0; 32], &[])).unwrap();
        let body = init(&s, &[]).unwrap();
        assert_eq!(&body[..4], &[0x1c, 0, 0x4a, 0]);
        assert_eq!(body.len(), 4 + 28 + 4 + 176 + 4);
        assert_eq!(command(INIT_CMDID, &body)[..4], [1, 0, 0, 0]);
        let mut ev = vec![0u8; RDY_EV_BYTES];
        ev[..4].copy_from_slice(&7u32.to_le_bytes());
        ev[24..30].copy_from_slice(&[0, 3, 0x7f, 1, 2, 3]);
        let mut b = Vec::new();
        tlv(&mut b, tag::READY_EVENT, &ev);
        let r = ready(&b).unwrap();
        assert_eq!((r.sw_version, r.mac, r.status), (7, [0, 3, 0x7f, 1, 2, 3], 0));
        assert_eq!(event(&command(READY_EVENTID | 0xff00_0000, &b)).unwrap(), (READY_EVENTID, &b[..]));
        assert_eq!(tlvs(&[4, 0, 1, 0, 9]), Err(Error::Length));
    }
}
