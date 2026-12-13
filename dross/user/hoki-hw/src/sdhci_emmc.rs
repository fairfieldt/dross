// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted SDHCI v3.0 read-only eMMC sector reader, GPT parser,
//! FAT16 reader, and Qualcomm MDT/ELF32 segment loader for Fossil Gen 6 (`hoki`).
//!
//! Reads `/IMAGE/ADSP.MDT` and `ADSP.B00..B14` directly from the watch's own
//! `modem` eMMC partition via the `SDHC1` controller (`0x0782_4900`, already
//! initialized by `lk2nd`) with zero external binary blobs in the source tree.

extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;

// SDHCI standard register offsets from SDHC1 base (`0x0782_4900`, i.e. +0x900 in 0x0782_4000).
pub const SDHCI_REG_OFFSET: u64 = 0x900;
pub const SDHCI_BLK_SIZE: u64 = 0x04;
pub const SDHCI_BLK_COUNT: u64 = 0x06;
pub const SDHCI_ARGUMENT: u64 = 0x08;
pub const SDHCI_XFER_MODE: u64 = 0x0c;
pub const SDHCI_COMMAND: u64 = 0x0e;
pub const SDHCI_RESPONSE0: u64 = 0x10;
pub const SDHCI_BUFFER_DATA: u64 = 0x20;
pub const SDHCI_PRESENT_STATE: u64 = 0x24;
pub const SDHCI_INT_STATUS: u64 = 0x30;
pub const SDHCI_INT_ENABLE: u64 = 0x34;
pub const SDHCI_SIGNAL_ENABLE: u64 = 0x38;

const PRESENT_CMD_INHIBIT: u32 = 1 << 0;
const PRESENT_DAT_INHIBIT: u32 = 1 << 1;

const INT_CMD_COMPLETE: u32 = 1 << 0;
const INT_XFER_COMPLETE: u32 = 1 << 1;
const INT_BUF_READ_READY: u32 = 1 << 5;
const INT_ERROR_MASK: u32 = 0xffff_0000;

const XFER_BLK_CNT_EN: u16 = 1 << 1;
const XFER_AUTO_CMD12: u16 = 1 << 2;
const XFER_DATA_READ: u16 = 1 << 4;
const XFER_MULTI_BLK: u16 = 1 << 5;

const CMD_RESP_48: u16 = 0x02;
const CMD_RESP_48_BUSY: u16 = 0x03;
const CMD_CRC_CHECK: u16 = 1 << 3;
const CMD_INDEX_CHECK: u16 = 1 << 4;
const CMD_DATA_PRESENT: u16 = 1 << 5;

pub const SECTOR_BYTES: usize = 512;
const MAX_MULTI_SECTORS: u32 = 64; // 32 KiB per CMD18

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmmcError {
    Timeout(u32),
    HwError(u32),
    InvalidGpt,
    PartitionNotFound,
    InvalidFat,
    FileNotFound,
    InvalidElf,
    OutOfRange,
}

pub trait SdhciRegs {
    fn read32(&mut self, offset: u64) -> u32;
    fn write32(&mut self, offset: u64, value: u32);
    fn write16(&mut self, offset: u64, value: u16);
    fn pause(&mut self);
}

pub trait BlockReader {
    fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), EmmcError>;
}

pub struct SdhciEmmc<R: SdhciRegs> {
    regs: R,
}

impl<R: SdhciRegs> SdhciEmmc<R> {
    pub fn new(mut regs: R) -> Self {
        // Clear UHS/HS200 DLL feedback select so SDR commands sample directly off SDCLK.
        let vspec = regs.read32(0x10c);
        regs.write32(0x10c, vspec & !0x003c_0000);
        // Set HOST_CTL2 to 1.8V signaling + SDR12/legacy (no HS200/HS400).
        regs.write16(0x3e, 0x0008);
        // 1-bit PIO initially, 1.8V bus power ON (0x0b), clocks + max timeout ON.
        regs.write32(0x28, 0x0000_0b00);
        regs.write32(0x2c, 0x000f_0007);
        // Enable status bits for polling; mask hardware IRQ signals.
        regs.write32(SDHCI_INT_ENABLE, 0xffff_ffff);
        regs.write32(SDHCI_SIGNAL_ENABLE, 0);
        regs.write32(SDHCI_INT_STATUS, 0xffff_ffff);
        Self { regs }
    }

    pub fn set_bus_width_8bit(&mut self) {
        self.regs.write32(0x28, 0x0000_0b20);
    }

    pub fn present_state(&mut self) -> u32 {
        self.regs.read32(SDHCI_PRESENT_STATE)
    }

    pub fn reg(&mut self, off: u64) -> u32 {
        self.regs.read32(off)
    }

    pub fn reset_cmd_dat(&mut self) {
        let ctl = self.regs.read32(0x2c);
        self.regs.write32(0x2c, ctl | (0x06 << 24));
        for _ in 0..100_000 {
            if (self.regs.read32(0x2c) & (0x06 << 24)) == 0 {
                break;
            }
            self.regs.pause();
        }
        self.regs.write32(SDHCI_INT_STATUS, 0xffff_ffff);
    }

    pub fn send_cmd_dbg(&mut self, idx: u16, arg: u32, flags: u16, wait_busy: bool) -> Result<u32, (u32, u32, EmmcError)> {
        let mask = PRESENT_CMD_INHIBIT | if wait_busy { PRESENT_DAT_INHIBIT } else { 0 };
        if let Err(e) = self.wait_inhibit_clear(mask) {
            return Err((self.regs.read32(SDHCI_INT_STATUS), self.regs.read32(SDHCI_PRESENT_STATE), e));
        }
        self.regs.write32(SDHCI_INT_STATUS, 0xffff_ffff);
        self.regs.write32(SDHCI_ARGUMENT, arg);
        self.regs.write16(SDHCI_XFER_MODE, 0);
        self.regs.write16(SDHCI_COMMAND, (idx << 8) | flags);
        if let Err(e) = self.wait_int(INT_CMD_COMPLETE) {
            let st = self.regs.read32(SDHCI_INT_STATUS);
            let pr = self.regs.read32(SDHCI_PRESENT_STATE);
            self.reset_cmd_dat();
            return Err((st, pr, e));
        }
        if wait_busy {
            if let Err(e) = self.wait_int(INT_XFER_COMPLETE) {
                let st = self.regs.read32(SDHCI_INT_STATUS);
                let pr = self.regs.read32(SDHCI_PRESENT_STATE);
                self.reset_cmd_dat();
                return Err((st, pr, e));
            }
            for _ in 0..500_000 {
                if (self.regs.read32(SDHCI_PRESENT_STATE) & (1 << 20)) != 0 {
                    break;
                }
                self.regs.pause();
            }
        }
        Ok(self.regs.read32(SDHCI_RESPONSE0))
    }

    /// Wake the `lk2nd`-initialized eMMC card (`RCA = 2`) from `CMD5(SLEEP)` at 400 kHz,
    /// select it (`CMD7`), switch down from HS200 to clean 8-bit SDR (`CMD6` HS_TIMING=0,
    /// BUS_WIDTH=8-bit), and prepare for 19.2 MHz XO PIO reads.
    pub fn wake_emmc_sdr(&mut self, rca: u16) -> Result<u32, (u8, u32, u32, EmmcError)> {
        let rca_arg = (rca as u32) << 16;
        // 1. CMD5(AWAKE): SLP -> STBY (non-fatal if card is already awake on service restart).
        let r5 = self
            .send_cmd_dbg(5, rca_arg, CMD_RESP_48_BUSY | CMD_CRC_CHECK | CMD_INDEX_CHECK, true)
            .unwrap_or(0);
        // 2. CMD7(SELECT_CARD): STBY -> TRAN (non-fatal if already selected on restart).
        let _ = self.send_cmd_dbg(7, rca_arg, CMD_RESP_48_BUSY | CMD_CRC_CHECK | CMD_INDEX_CHECK, true);
        // 3. CMD6: SWITCH EXT_CSD[185] HS_TIMING = 0 (backwards-compat SDR, no HS200 DLL needed).
        let _ = self
            .send_cmd_dbg(6, 0x03b9_0000, CMD_RESP_48_BUSY | CMD_CRC_CHECK | CMD_INDEX_CHECK, true)
            .map_err(|(s, p, e)| (61, s, p, e))?;
        // 4. CMD6: SWITCH EXT_CSD[183] BUS_WIDTH = 2 (8-bit SDR).
        let _ = self
            .send_cmd_dbg(6, 0x03b7_0200, CMD_RESP_48_BUSY | CMD_CRC_CHECK | CMD_INDEX_CHECK, true)
            .map_err(|(s, p, e)| (62, s, p, e))?;
        self.set_bus_width_8bit();
        Ok(r5)
    }

    fn wait_inhibit_clear(&mut self, mask: u32) -> Result<(), EmmcError> {
        for _ in 0..500_000 {
            if (self.regs.read32(SDHCI_PRESENT_STATE) & mask) == 0 {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(EmmcError::Timeout(self.regs.read32(SDHCI_PRESENT_STATE)))
    }

    fn wait_int(&mut self, flag: u32) -> Result<(), EmmcError> {
        for _ in 0..2_000_000 {
            let st = self.regs.read32(SDHCI_INT_STATUS);
            if (st & INT_ERROR_MASK) != 0 {
                self.regs.write32(SDHCI_INT_STATUS, st);
                return Err(EmmcError::HwError(st));
            }
            if (st & flag) != 0 {
                self.regs.write32(SDHCI_INT_STATUS, flag);
                return Ok(());
            }
            self.regs.pause();
        }
        Err(EmmcError::Timeout(self.regs.read32(SDHCI_INT_STATUS)))
    }

    fn read_chunk(&mut self, lba: u32, sectors: u32, out: &mut [u8]) -> Result<(), EmmcError> {
        self.wait_inhibit_clear(PRESENT_CMD_INHIBIT | PRESENT_DAT_INHIBIT)?;
        self.regs.write32(SDHCI_INT_STATUS, 0xffff_ffff);
        // Block size = 512 bytes (host DMA boundary = 0 since PIO mode).
        self.regs.write16(SDHCI_BLK_SIZE, SECTOR_BYTES as u16);
        self.regs.write16(SDHCI_BLK_COUNT, sectors as u16);
        self.regs.write32(SDHCI_ARGUMENT, lba);

        let (cmd_idx, xfer_mode) = if sectors == 1 {
            (17u16, XFER_DATA_READ)
        } else {
            (
                18u16,
                XFER_DATA_READ | XFER_MULTI_BLK | XFER_BLK_CNT_EN | XFER_AUTO_CMD12,
            )
        };
        let cmd_reg = (cmd_idx << 8) | CMD_DATA_PRESENT | CMD_INDEX_CHECK | CMD_CRC_CHECK | CMD_RESP_48;
        self.regs.write16(SDHCI_XFER_MODE, xfer_mode);
        self.regs.write16(SDHCI_COMMAND, cmd_reg);
        self.wait_int(INT_CMD_COMPLETE)?;

        for s in 0..(sectors as usize) {
            self.wait_int(INT_BUF_READ_READY)?;
            let dst = &mut out[s * SECTOR_BYTES..(s + 1) * SECTOR_BYTES];
            for w in 0..(SECTOR_BYTES / 4) {
                let word = self.regs.read32(SDHCI_BUFFER_DATA);
                dst[w * 4..(w + 1) * 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        self.wait_int(INT_XFER_COMPLETE)?;
        Ok(())
    }
}

impl<R: SdhciRegs> BlockReader for SdhciEmmc<R> {
    fn read_sectors(&mut self, mut lba: u64, buf: &mut [u8]) -> Result<(), EmmcError> {
        if buf.len() % SECTOR_BYTES != 0 {
            return Err(EmmcError::OutOfRange);
        }
        let mut off = 0usize;
        let mut rem = (buf.len() / SECTOR_BYTES) as u32;
        while rem > 0 {
            let chunk = rem.min(MAX_MULTI_SECTORS);
            let bytes = (chunk as usize) * SECTOR_BYTES;
            self.read_chunk(lba as u32, chunk, &mut buf[off..off + bytes])?;
            lba += chunk as u64;
            off += bytes;
            rem -= chunk;
        }
        Ok(())
    }
}

/// Locate a GPT partition by ASCII name (case-insensitive) and return `(first_lba, last_lba)`.
pub fn find_gpt_partition<B: BlockReader>(dev: &mut B, target: &str) -> Result<(u64, u64), EmmcError> {
    let mut hdr = [0u8; SECTOR_BYTES];
    dev.read_sectors(1, &mut hdr)?;
    if &hdr[0..8] != b"EFI PART" {
        return Err(EmmcError::InvalidGpt);
    }
    let entries_lba = u64::from_le_bytes(hdr[72..80].try_into().unwrap());
    let num_entries = u32::from_le_bytes(hdr[80..84].try_into().unwrap()).min(256) as usize;
    let entry_size = u32::from_le_bytes(hdr[84..88].try_into().unwrap()) as usize;
    if entry_size < 128 || entry_size > 512 || (SECTOR_BYTES % entry_size) != 0 {
        return Err(EmmcError::InvalidGpt);
    }
    let per_sector = SECTOR_BYTES / entry_size;
    let sectors = (num_entries + per_sector - 1) / per_sector;
    let mut sec = [0u8; SECTOR_BYTES];
    for s in 0..sectors {
        dev.read_sectors(entries_lba + s as u64, &mut sec)?;
        for i in 0..per_sector {
            let e = &sec[i * entry_size..(i + 1) * entry_size];
            if e[0..16].iter().all(|&b| b == 0) {
                continue;
            }
            let first = u64::from_le_bytes(e[32..40].try_into().unwrap());
            let last = u64::from_le_bytes(e[40..48].try_into().unwrap());
            let mut matched = true;
            let mut len = 0usize;
            for j in 0..36 {
                let ch = u16::from_le_bytes([e[56 + j * 2], e[56 + j * 2 + 1]]);
                if ch == 0 {
                    break;
                }
                if len >= target.len()
                    || ch > 127
                    || !(ch as u8).eq_ignore_ascii_case(&target.as_bytes()[len])
                {
                    matched = false;
                    break;
                }
                len += 1;
            }
            if matched && len == target.len() {
                return Ok((first, last));
            }
        }
    }
    Err(EmmcError::PartitionNotFound)
}

/// Minimal read-only FAT16 filesystem reader for Qualcomm `modem` `/IMAGE` partitions.
pub struct Fat16 {
    part_lba: u64,
    spc: u32,
    root_lba: u64,
    root_sectors: u32,
    data_lba: u64,
    fat: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct FatEntry {
    pub cluster: u16,
    pub size: u32,
    pub is_dir: bool,
}

impl Fat16 {
    pub fn mount<B: BlockReader>(dev: &mut B, part_lba: u64) -> Result<Self, EmmcError> {
        let mut bpb = [0u8; SECTOR_BYTES];
        dev.read_sectors(part_lba, &mut bpb)?;
        let bps = u16::from_le_bytes([bpb[11], bpb[12]]) as usize;
        let spc = bpb[13] as u32;
        let rsvd = u16::from_le_bytes([bpb[14], bpb[15]]) as u64;
        let nfats = bpb[16] as u64;
        let root_ents = u16::from_le_bytes([bpb[17], bpb[18]]) as u32;
        let spf = u16::from_le_bytes([bpb[22], bpb[23]]) as u64;
        if bps != SECTOR_BYTES || spc == 0 || spf == 0 || root_ents == 0 {
            return Err(EmmcError::InvalidFat);
        }
        let fat_lba = part_lba + rsvd;
        let root_lba = fat_lba + nfats * spf;
        let root_sectors = (root_ents * 32 + SECTOR_BYTES as u32 - 1) / SECTOR_BYTES as u32;
        let data_lba = root_lba + root_sectors as u64;
        let mut fat = vec![0u8; (spf as usize) * SECTOR_BYTES];
        dev.read_sectors(fat_lba, &mut fat)?;
        Ok(Self {
            part_lba,
            spc,
            root_lba,
            root_sectors,
            data_lba,
            fat,
        })
    }

    pub fn part_lba(&self) -> u64 {
        self.part_lba
    }

    fn next_cluster(&self, c: u16) -> u16 {
        let off = (c as usize) * 2;
        if off + 2 > self.fat.len() {
            return 0xffff;
        }
        u16::from_le_bytes([self.fat[off], self.fat[off + 1]])
    }

    fn find_in_dir_bytes(buf: &[u8], name83: &str) -> Option<FatEntry> {
        let (want_base, want_ext) = name83.split_once('.').unwrap_or((name83, ""));
        for chunk in buf.chunks_exact(32) {
            if chunk[0] == 0 {
                break;
            }
            if chunk[0] == 0xe5 || chunk[11] == 0x0f {
                continue;
            }
            let base = core::str::from_utf8(&chunk[0..8]).ok()?.trim_end();
            let ext = core::str::from_utf8(&chunk[8..11]).ok()?.trim_end();
            if base.eq_ignore_ascii_case(want_base) && ext.eq_ignore_ascii_case(want_ext) {
                let cluster = u16::from_le_bytes([chunk[26], chunk[27]]);
                let size = u32::from_le_bytes([chunk[28], chunk[29], chunk[30], chunk[31]]);
                return Some(FatEntry {
                    cluster,
                    size,
                    is_dir: (chunk[11] & 0x10) != 0,
                });
            }
        }
        None
    }

    pub fn find_in_root<B: BlockReader>(&self, dev: &mut B, name: &str) -> Result<FatEntry, EmmcError> {
        let mut root = vec![0u8; (self.root_sectors as usize) * SECTOR_BYTES];
        dev.read_sectors(self.root_lba, &mut root)?;
        Self::find_in_dir_bytes(&root, name).ok_or(EmmcError::FileNotFound)
    }

    pub fn read_cluster_chain<B: BlockReader>(
        &self,
        dev: &mut B,
        start: u16,
        max_bytes: usize,
    ) -> Result<Vec<u8>, EmmcError> {
        let cluster_bytes = (self.spc as usize) * SECTOR_BYTES;
        let mut out = Vec::new();
        let mut c = start;
        let mut guard = 0usize;
        while c >= 2 && c < 0xfff8 && out.len() < max_bytes && guard < 4096 {
            let lba = self.data_lba + ((c - 2) as u64) * (self.spc as u64);
            let old = out.len();
            out.resize(old + cluster_bytes, 0);
            dev.read_sectors(lba, &mut out[old..old + cluster_bytes])?;
            c = self.next_cluster(c);
            guard += 1;
        }
        if out.len() > max_bytes {
            out.truncate(max_bytes);
        }
        Ok(out)
    }

    /// Stream a file directly into a sink callback (zero large heap copies for 7+ MiB ADSP segments).
    pub fn stream_file<B: BlockReader, F: FnMut(usize, &[u8])>(
        &self,
        dev: &mut B,
        entry: FatEntry,
        mut write_chunk: F,
    ) -> Result<usize, EmmcError> {
        let cluster_bytes = (self.spc as usize) * SECTOR_BYTES;
        let mut scratch = vec![0u8; cluster_bytes];
        let mut c = entry.cluster;
        let mut written = 0usize;
        let total = entry.size as usize;
        let mut guard = 0usize;
        while c >= 2 && c < 0xfff8 && written < total && guard < 4096 {
            // Coalesce contiguous clusters up to 2 clusters (32 KiB) per read for speed.
            let lba = self.data_lba + ((c - 2) as u64) * (self.spc as u64);
            dev.read_sectors(lba, &mut scratch)?;
            let take = (total - written).min(cluster_bytes);
            write_chunk(written, &scratch[..take]);
            written += take;
            c = self.next_cluster(c);
            guard += 1;
        }
        Ok(written)
    }

    pub fn find_in_subdir<B: BlockReader>(
        &self,
        dev: &mut B,
        dir_cluster: u16,
        name: &str,
    ) -> Result<FatEntry, EmmcError> {
        let buf = self.read_cluster_chain(dev, dir_cluster, 64 * 1024)?;
        Self::find_in_dir_bytes(&buf, name).ok_or(EmmcError::FileNotFound)
    }

    /// Return all 8.3 filenames in a FAT16 subdirectory whose extension matches `ext` (case-insensitive).
    pub fn list_subdir_ext<B: BlockReader>(
        &self,
        dev: &mut B,
        dir_cluster: u16,
        ext: &str,
    ) -> Result<Vec<alloc::string::String>, EmmcError> {
        let buf = self.read_cluster_chain(dev, dir_cluster, 64 * 1024)?;
        let mut names = Vec::new();
        for chunk in buf.chunks_exact(32) {
            if chunk[0] == 0 {
                break;
            }
            if chunk[0] == 0xe5 || chunk[11] == 0x0f {
                continue;
            }
            if let (Ok(base), Ok(fext)) = (
                core::str::from_utf8(&chunk[0..8]),
                core::str::from_utf8(&chunk[8..11]),
            ) {
                let b = base.trim_end();
                let e = fext.trim_end();
                if e.eq_ignore_ascii_case(ext) {
                    let mut s = alloc::string::String::from(b);
                    s.push('.');
                    s.push_str(e);
                    names.push(s);
                }
            }
        }
        Ok(names)
    }
}

/// Parsed Qualcomm ELF32 MDT loadable segment descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MdtSegment {
    pub index: usize,
    pub p_pa: u32,
    pub p_filesz: u32,
    pub p_memsz: u32,
}

/// Parse Qualcomm ELF32 `.MDT` header and return `(min_pa, total_span, loadable_segments)`.
pub fn parse_mdt_elf32(mdt: &[u8]) -> Result<(u32, u32, Vec<MdtSegment>), EmmcError> {
    if mdt.len() < 52 || &mdt[0..4] != b"\x7fELF" || mdt[4] != 1 {
        return Err(EmmcError::InvalidElf);
    }
    let e_phoff = u32::from_le_bytes(mdt[28..32].try_into().unwrap()) as usize;
    let e_phentsize = u16::from_le_bytes(mdt[42..44].try_into().unwrap()) as usize;
    let e_phnum = u16::from_le_bytes(mdt[44..46].try_into().unwrap()) as usize;
    if e_phentsize < 32 || e_phoff + e_phentsize * e_phnum > mdt.len() {
        return Err(EmmcError::InvalidElf);
    }
    let mut segs = Vec::new();
    let mut min_pa = u32::MAX;
    let mut max_pa = 0u32;
    for i in 0..e_phnum {
        let off = e_phoff + i * e_phentsize;
        let p_type = u32::from_le_bytes(mdt[off..off + 4].try_into().unwrap());
        let p_pa = u32::from_le_bytes(mdt[off + 12..off + 16].try_into().unwrap());
        let p_filesz = u32::from_le_bytes(mdt[off + 16..off + 20].try_into().unwrap());
        let p_memsz = u32::from_le_bytes(mdt[off + 20..off + 24].try_into().unwrap());
        let p_flags = u32::from_le_bytes(mdt[off + 24..off + 28].try_into().unwrap());
        let is_hash = ((p_flags >> 24) & 7) == 2;
        if p_type == 1 && !is_hash && p_memsz > 0 {
            let end = p_pa.checked_add(p_memsz).ok_or(EmmcError::InvalidElf)?;
            min_pa = min_pa.min(p_pa);
            max_pa = max_pa.max(end);
            segs.push(MdtSegment {
                index: i,
                p_pa,
                p_filesz,
                p_memsz,
            });
        }
    }
    if segs.is_empty() {
        return Err(EmmcError::InvalidElf);
    }
    Ok((min_pa, max_pa - min_pa, segs))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemDisk(Vec<u8>);

    impl BlockReader for MemDisk {
        fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), EmmcError> {
            let off = (lba as usize) * SECTOR_BYTES;
            buf.copy_from_slice(&self.0[off..off + buf.len()]);
            Ok(())
        }
    }

    #[test]
    fn parses_gpt_partition_name() {
        let mut disk = MemDisk(vec![0u8; 4 * SECTOR_BYTES]);
        // LBA 1: GPT header
        disk.0[512..520].copy_from_slice(b"EFI PART");
        disk.0[512 + 72..512 + 80].copy_from_slice(&2u64.to_le_bytes());
        disk.0[512 + 80..512 + 84].copy_from_slice(&4u32.to_le_bytes());
        disk.0[512 + 84..512 + 88].copy_from_slice(&128u32.to_le_bytes());
        // LBA 2: entry 0 = "modem"
        let e = 2 * 512;
        disk.0[e] = 1; // non-zero type GUID
        disk.0[e + 32..e + 40].copy_from_slice(&100u64.to_le_bytes());
        disk.0[e + 40..e + 48].copy_from_slice(&200u64.to_le_bytes());
        for (i, b) in b"modem".iter().enumerate() {
            disk.0[e + 56 + i * 2] = *b;
        }
        assert_eq!(find_gpt_partition(&mut disk, "modem"), Ok((100, 200)));
        assert_eq!(find_gpt_partition(&mut disk, "missing"), Err(EmmcError::PartitionNotFound));
    }

    #[test]
    fn parses_elf32_mdt_segments() {
        let mut mdt = vec![0u8; 52 + 3 * 32];
        mdt[0..4].copy_from_slice(b"\x7fELF");
        mdt[4] = 1;
        mdt[28..32].copy_from_slice(&52u32.to_le_bytes());
        mdt[42..44].copy_from_slice(&32u16.to_le_bytes());
        mdt[44..46].copy_from_slice(&3u16.to_le_bytes());
        // ph[1]: hash segment (skipped)
        let p1 = 52 + 32;
        mdt[p1..p1 + 4].copy_from_slice(&0u32.to_le_bytes());
        mdt[p1 + 24..p1 + 28].copy_from_slice(&0x0220_0000u32.to_le_bytes());
        // ph[2]: PT_LOAD at 0x8a20_0000, filesz=1024, memsz=4096
        let p2 = 52 + 64;
        mdt[p2..p2 + 4].copy_from_slice(&1u32.to_le_bytes());
        mdt[p2 + 12..p2 + 16].copy_from_slice(&0x8a20_0000u32.to_le_bytes());
        mdt[p2 + 16..p2 + 20].copy_from_slice(&1024u32.to_le_bytes());
        mdt[p2 + 20..p2 + 24].copy_from_slice(&4096u32.to_le_bytes());
        mdt[p2 + 24..p2 + 28].copy_from_slice(&0x0800_0005u32.to_le_bytes());

        let (min_pa, span, segs) = parse_mdt_elf32(&mdt).unwrap();
        assert_eq!(min_pa, 0x8a20_0000);
        assert_eq!(span, 4096);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].index, 2);
    }
}
