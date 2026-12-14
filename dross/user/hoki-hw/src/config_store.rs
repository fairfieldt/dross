// SPDX-License-Identifier: GPL-2.0-only
//! Power-loss-safe A/B persistent configuration store for Fossil Gen 6 (`hoki`).
//!
//! Stored in the last 32 sectors (16 KiB = two 8 KiB ping-pong slots) of the
//! unused Android `cache` eMMC partition. Each slot carries an 8-byte magic
//! header, monotonic generation counter, payload length, and IEEE 802.3 CRC-32
//! checksum. On save, writes always go to the alternate slot and are read back
//! and verified before returning, so power loss mid-write always falls back
//! cleanly to the previous valid slot.
extern crate alloc;

use alloc::{string::String, vec, vec::Vec};

use crate::sdhci_emmc::{BlockReader, BlockWriter, EmmcError, SECTOR_BYTES};

pub const CONFIG_MAGIC: [u8; 8] = *b"DRSCFG01";
pub const CONFIG_SLOT_SECTORS: u64 = 16; // 8 KiB per slot
pub const CONFIG_SLOT_BYTES: usize = (CONFIG_SLOT_SECTORS as usize) * SECTOR_BYTES;
pub const CONFIG_TOTAL_SECTORS: u64 = CONFIG_SLOT_SECTORS * 2; // 32 sectors (A + B)
const HEADER_BYTES: usize = 20; // 8 magic + 4 gen + 4 len + 4 crc32
const MAX_PAYLOAD_BYTES: usize = CONFIG_SLOT_BYTES - HEADER_BYTES;

const TAG_WIFI_SSID: u8 = 1;
const TAG_WIFI_PASS: u8 = 2;
const TAG_BT_PEER: u8 = 3;
const TAG_BT_KEY: u8 = 4;
const TAG_OPENAI_KEY: u8 = 5;
const TAG_OPENAI_REFRESH: u8 = 6;
const TAG_AUDIO_ROUTE: u8 = 7;

/// Persistent Fossil Gen 6 watch configuration stored across reboots on eMMC.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchConfig {
    pub wifi_ssid: String,
    pub wifi_pass: String,
    pub bt_peer: Option<[u8; 6]>,
    pub bt_key: Option<[u8; 16]>,
    pub openai_api_key: String,
    pub openai_refresh_token: String,
    /// `0` = Watch DMIC0 + TFA9897 speaker, `1` = Bluetooth Headset SCO.
    pub audio_route: u8,
}

/// Subset exchanged over `audio-pcm` IPC between `hoki-audiod` (eMMC owner) and `hoki-chatd`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatPersistedConfig {
    pub openai_api_key: String,
    pub openai_refresh_token: String,
    pub audio_route: u8,
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn push_tlv(out: &mut Vec<u8>, tag: u8, val: &[u8]) {
    if val.is_empty() || val.len() > u16::MAX as usize {
        return;
    }
    out.push(tag);
    out.extend_from_slice(&(val.len() as u16).to_le_bytes());
    out.extend_from_slice(val);
}

impl WatchConfig {
    pub fn encode_tlv(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        push_tlv(&mut out, TAG_WIFI_SSID, self.wifi_ssid.as_bytes());
        push_tlv(&mut out, TAG_WIFI_PASS, self.wifi_pass.as_bytes());
        if let Some(peer) = self.bt_peer {
            push_tlv(&mut out, TAG_BT_PEER, &peer);
        }
        if let Some(key) = self.bt_key {
            push_tlv(&mut out, TAG_BT_KEY, &key);
        }
        push_tlv(&mut out, TAG_OPENAI_KEY, self.openai_api_key.as_bytes());
        push_tlv(&mut out, TAG_OPENAI_REFRESH, self.openai_refresh_token.as_bytes());
        push_tlv(&mut out, TAG_AUDIO_ROUTE, &[self.audio_route]);
        out
    }

    pub fn decode_tlv(mut data: &[u8]) -> Option<Self> {
        let mut cfg = Self::default();
        while !data.is_empty() {
            if data.len() < 3 {
                return None;
            }
            let tag = data[0];
            let len = u16::from_le_bytes([data[1], data[2]]) as usize;
            data = &data[3..];
            if data.len() < len {
                return None;
            }
            let val = &data[..len];
            data = &data[len..];
            match tag {
                TAG_WIFI_SSID => cfg.wifi_ssid = String::from(core::str::from_utf8(val).ok()?),
                TAG_WIFI_PASS => cfg.wifi_pass = String::from(core::str::from_utf8(val).ok()?),
                TAG_BT_PEER if len == 6 => {
                    let mut p = [0u8; 6];
                    p.copy_from_slice(val);
                    cfg.bt_peer = Some(p);
                }
                TAG_BT_KEY if len == 16 => {
                    let mut k = [0u8; 16];
                    k.copy_from_slice(val);
                    cfg.bt_key = Some(k);
                }
                TAG_OPENAI_KEY => cfg.openai_api_key = String::from(core::str::from_utf8(val).ok()?),
                TAG_OPENAI_REFRESH => {
                    cfg.openai_refresh_token = String::from(core::str::from_utf8(val).ok()?)
                }
                TAG_AUDIO_ROUTE if len == 1 => cfg.audio_route = val[0],
                _ => {} // Ignore unknown tags for forward compatibility.
            }
        }
        Some(cfg)
    }

    pub fn chat_subset(&self) -> ChatPersistedConfig {
        ChatPersistedConfig {
            openai_api_key: self.openai_api_key.clone(),
            openai_refresh_token: self.openai_refresh_token.clone(),
            audio_route: self.audio_route,
        }
    }

    pub fn apply_chat_subset(&mut self, chat: &ChatPersistedConfig) {
        self.openai_api_key = chat.openai_api_key.clone();
        self.openai_refresh_token = chat.openai_refresh_token.clone();
        self.audio_route = chat.audio_route;
    }
}

impl ChatPersistedConfig {
    pub fn encode_tlv(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.openai_api_key.len() + self.openai_refresh_token.len());
        push_tlv(&mut out, TAG_OPENAI_KEY, self.openai_api_key.as_bytes());
        push_tlv(&mut out, TAG_OPENAI_REFRESH, self.openai_refresh_token.as_bytes());
        push_tlv(&mut out, TAG_AUDIO_ROUTE, &[self.audio_route]);
        out
    }

    pub fn decode_tlv(data: &[u8]) -> Option<Self> {
        let full = WatchConfig::decode_tlv(data)?;
        Some(full.chat_subset())
    }
}

fn slot_lbas(part_first_lba: u64, part_last_lba: u64) -> Result<(u64, u64), EmmcError> {
    if part_last_lba < part_first_lba.saturating_add(CONFIG_TOTAL_SECTORS - 1) {
        return Err(EmmcError::OutOfRange);
    }
    let slot_a = part_last_lba - (CONFIG_TOTAL_SECTORS - 1);
    let slot_b = slot_a + CONFIG_SLOT_SECTORS;
    Ok((slot_a, slot_b))
}

fn encode_slot(cfg: &WatchConfig, generation: u32) -> Result<Vec<u8>, EmmcError> {
    let payload = cfg.encode_tlv();
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(EmmcError::OutOfRange);
    }
    let mut buf = vec![0u8; CONFIG_SLOT_BYTES];
    buf[0..8].copy_from_slice(&CONFIG_MAGIC);
    buf[8..12].copy_from_slice(&generation.to_le_bytes());
    buf[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    buf[HEADER_BYTES..HEADER_BYTES + payload.len()].copy_from_slice(&payload);
    let mut crc_in = Vec::with_capacity(16 + payload.len());
    crc_in.extend_from_slice(&buf[0..16]);
    crc_in.extend_from_slice(&payload);
    let crc = crc32_ieee(&crc_in);
    buf[16..20].copy_from_slice(&crc.to_le_bytes());
    Ok(buf)
}

fn decode_slot(buf: &[u8]) -> Option<(WatchConfig, u32)> {
    if buf.len() < HEADER_BYTES || buf[0..8] != CONFIG_MAGIC {
        return None;
    }
    let generation = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let payload_len = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let stored_crc = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
    if generation == 0 || payload_len > MAX_PAYLOAD_BYTES || HEADER_BYTES + payload_len > buf.len() {
        return None;
    }
    let payload = &buf[HEADER_BYTES..HEADER_BYTES + payload_len];
    let mut crc_in = Vec::with_capacity(16 + payload_len);
    crc_in.extend_from_slice(&buf[0..16]);
    crc_in.extend_from_slice(payload);
    if crc32_ieee(&crc_in) != stored_crc {
        return None;
    }
    let cfg = WatchConfig::decode_tlv(payload)?;
    Some((cfg, generation))
}

/// Load the newest valid [`WatchConfig`] from the A/B slots at the tail of `cache`.
/// Returns `(WatchConfig::default(), 0)` if neither slot has been initialized yet.
pub fn load_watch_config<B: BlockReader>(
    dev: &mut B,
    part_first_lba: u64,
    part_last_lba: u64,
) -> Result<(WatchConfig, u32), EmmcError> {
    let (slot_a, slot_b) = slot_lbas(part_first_lba, part_last_lba)?;
    let mut buf_a = vec![0u8; CONFIG_SLOT_BYTES];
    let mut buf_b = vec![0u8; CONFIG_SLOT_BYTES];
    dev.read_sectors(slot_a, &mut buf_a)?;
    dev.read_sectors(slot_b, &mut buf_b)?;
    match (decode_slot(&buf_a), decode_slot(&buf_b)) {
        (Some((ca, ga)), Some((cb, gb))) => {
            if gb > ga {
                Ok((cb, gb))
            } else {
                Ok((ca, ga))
            }
        }
        (Some(a), None) => Ok(a),
        (None, Some(b)) => Ok(b),
        (None, None) => Ok((WatchConfig::default(), 0)),
    }
}

/// Persist `cfg` into the alternate A/B slot at the tail of `cache`, then read back
/// and verify CRC-32 before returning the new generation counter.
pub fn save_watch_config<B: BlockReader + BlockWriter>(
    dev: &mut B,
    part_first_lba: u64,
    part_last_lba: u64,
    cfg: &WatchConfig,
    prev_gen: u32,
) -> Result<u32, EmmcError> {
    let (slot_a, slot_b) = slot_lbas(part_first_lba, part_last_lba)?;
    let next_gen = prev_gen.wrapping_add(1).max(1);
    let target_lba = if (next_gen & 1) == 1 { slot_a } else { slot_b };
    let encoded = encode_slot(cfg, next_gen)?;
    dev.write_sectors(target_lba, &encoded)?;

    let mut verify = vec![0u8; CONFIG_SLOT_BYTES];
    dev.read_sectors(target_lba, &mut verify)?;
    let Some((_, verified_gen)) = decode_slot(&verify) else {
        return Err(EmmcError::HwError(0xdead_cf01));
    };
    if verified_gen != next_gen {
        return Err(EmmcError::HwError(0xdead_cf02));
    }
    Ok(next_gen)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemBlockDev {
        data: Vec<u8>,
    }

    impl MemBlockDev {
        fn new(sectors: usize) -> Self {
            Self {
                data: vec![0u8; sectors * SECTOR_BYTES],
            }
        }
    }

    impl BlockReader for MemBlockDev {
        fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), EmmcError> {
            let off = (lba as usize) * SECTOR_BYTES;
            if off + buf.len() > self.data.len() {
                return Err(EmmcError::OutOfRange);
            }
            buf.copy_from_slice(&self.data[off..off + buf.len()]);
            Ok(())
        }
    }

    impl BlockWriter for MemBlockDev {
        fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> Result<(), EmmcError> {
            let off = (lba as usize) * SECTOR_BYTES;
            if buf.len() % SECTOR_BYTES != 0 || off + buf.len() > self.data.len() {
                return Err(EmmcError::OutOfRange);
            }
            self.data[off..off + buf.len()].copy_from_slice(buf);
            Ok(())
        }
    }

    #[test]
    fn ab_ping_pong_save_load_and_torn_write_recovery() {
        let mut dev = MemBlockDev::new(64);
        let first = 0u64;
        let last = 63u64;

        // Uninitialized partition returns empty default with gen=0.
        let (c0, g0) = load_watch_config(&mut dev, first, last).unwrap();
        assert_eq!(g0, 0);
        assert_eq!(c0, WatchConfig::default());

        // Gen 1 -> writes to Slot A.
        let cfg1 = WatchConfig {
            wifi_ssid: String::from("TestNet"),
            wifi_pass: String::from("secret-pass"),
            bt_peer: Some([1, 2, 3, 4, 5, 6]),
            bt_key: Some([0xaa; 16]),
            openai_api_key: String::from("sk-test-111"),
            openai_refresh_token: String::from("rt-test-111"),
            audio_route: 1,
        };
        let g1 = save_watch_config(&mut dev, first, last, &cfg1, g0).unwrap();
        assert_eq!(g1, 1);
        let (loaded1, lg1) = load_watch_config(&mut dev, first, last).unwrap();
        assert_eq!(lg1, 1);
        assert_eq!(loaded1, cfg1);

        // Gen 2 -> writes to Slot B, leaving Slot A intact.
        let mut cfg2 = cfg1.clone();
        cfg2.openai_api_key = String::from("sk-test-222");
        cfg2.audio_route = 0;
        let g2 = save_watch_config(&mut dev, first, last, &cfg2, g1).unwrap();
        assert_eq!(g2, 2);
        let (loaded2, lg2) = load_watch_config(&mut dev, first, last).unwrap();
        assert_eq!(lg2, 2);
        assert_eq!(loaded2, cfg2);

        // Simulate a torn write corrupting Slot B -> must recover intact Gen 1 from Slot A!
        let (_, slot_b) = slot_lbas(first, last).unwrap();
        dev.data[(slot_b as usize) * SECTOR_BYTES + 24] ^= 0xff;
        let (recovered, rg) = load_watch_config(&mut dev, first, last).unwrap();
        assert_eq!(rg, 1);
        assert_eq!(recovered, cfg1);
    }

    #[test]
    fn chat_ipc_subset_roundtrips_cleanly() {
        let chat = ChatPersistedConfig {
            openai_api_key: String::from("sk-proj-abc123"),
            openai_refresh_token: String::from("rt-xyz789"),
            audio_route: 1,
        };
        let wire = chat.encode_tlv();
        let dec = ChatPersistedConfig::decode_tlv(&wire).unwrap();
        assert_eq!(dec, chat);
    }
}
