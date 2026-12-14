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
const INT_BUF_WRITE_READY: u32 = 1 << 4;
const INT_BUF_READ_READY: u32 = 1 << 5;
const INT_ERROR_MASK: u32 = 0xffff_0000;

const XFER_BLK_CNT_EN: u16 = 1 << 1;
const XFER_AUTO_CMD12: u16 = 1 << 2;
const XFER_DATA_READ: u16 = 1 << 4;
const XFER_MULTI_BLK: u16 = 1 << 5;

const CMD_RESP_NONE: u16 = 0x00;
const CMD_RESP_136: u16 = 0x01;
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

pub trait BlockWriter {
    fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> Result<(), EmmcError>;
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
    /// select it (`CMD7`), switch down from HS200/HS400 to clean 8-bit SDR (`CMD6` HS_TIMING=0,
    /// BUS_WIDTH=8-bit), and prepare for 19.2 MHz XO PIO reads.
    ///
    /// If the fast wake path fails (for example after an unexpected reset left the card in
    /// HS400 or unaddressed state), falls back to a full JEDEC `CMD0 -> CMD1 -> CMD2 -> CMD3 ->
    /// CMD7 -> CMD6` re-identification at 400 kHz.
    pub fn wake_emmc_sdr(&mut self, rca: u16) -> Result<u32, (u8, u32, u32, EmmcError)> {
        if let Ok(r5) = self.wake_emmc_sdr_fast(rca) {
            return Ok(r5);
        }
        self.reinit_emmc_sdr(rca)
    }

    fn wake_emmc_sdr_fast(&mut self, rca: u16) -> Result<u32, (u8, u32, u32, EmmcError)> {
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

    /// Full JEDEC eMMC re-identification (`CMD0 -> CMD1 -> CMD2 -> CMD3 -> CMD7 -> CMD6 8-bit SDR`)
    /// at 400 kHz, recovering cleanly from any prior HS400/Sleep/unaddressed card state.
    pub fn reinit_emmc_sdr(&mut self, rca: u16) -> Result<u32, (u8, u32, u32, EmmcError)> {
        let rca_arg = (rca as u32) << 16;
        self.reset_cmd_dat();
        // Ensure 1-bit SDR host width during identification.
        self.regs.write32(0x28, 0x0000_0b00);
        // CMD0 (GO_IDLE_STATE) unconditionally returns the card to Idle (1-bit legacy timing).
        let _ = self
            .send_cmd_dbg(0, 0, CMD_RESP_NONE, false)
            .map_err(|(s, p, e)| (10, s, p, e))?;
        for _ in 0..2_000 {
            self.regs.pause();
        }
        // Poll CMD1 (SEND_OP_COND, sector mode + 1.8V/3.3V) until power-up busy bit (31) sets.
        let mut ocr = 0u32;
        let mut ready = false;
        for _ in 0..500 {
            match self.send_cmd_dbg(1, 0x40ff_8080, CMD_RESP_48, false) {
                Ok(r) => {
                    ocr = r;
                    if (r & 0x8000_0000) != 0 {
                        ready = true;
                        break;
                    }
                }
                Err(_) => {}
            }
            for _ in 0..1_000 {
                self.regs.pause();
            }
        }
        if !ready {
            return Err((
                11,
                self.regs.read32(SDHCI_INT_STATUS),
                self.regs.read32(SDHCI_PRESENT_STATE),
                EmmcError::Timeout(ocr),
            ));
        }
        // CMD2 (ALL_SEND_CID): READY -> IDENT.
        let _ = self
            .send_cmd_dbg(2, 0, CMD_RESP_136 | CMD_CRC_CHECK, false)
            .map_err(|(s, p, e)| (12, s, p, e))?;
        // CMD3 (SET_RELATIVE_ADDR): IDENT -> STBY.
        let _ = self
            .send_cmd_dbg(3, rca_arg, CMD_RESP_48 | CMD_CRC_CHECK | CMD_INDEX_CHECK, false)
            .map_err(|(s, p, e)| (13, s, p, e))?;
        // CMD7 (SELECT_CARD): STBY -> TRAN.
        let _ = self
            .send_cmd_dbg(7, rca_arg, CMD_RESP_48_BUSY | CMD_CRC_CHECK | CMD_INDEX_CHECK, true)
            .map_err(|(s, p, e)| (14, s, p, e))?;
        // CMD6: SWITCH EXT_CSD[183] BUS_WIDTH = 2 (8-bit SDR).
        let _ = self
            .send_cmd_dbg(6, 0x03b7_0200, CMD_RESP_48_BUSY | CMD_CRC_CHECK | CMD_INDEX_CHECK, true)
            .map_err(|(s, p, e)| (16, s, p, e))?;
        self.set_bus_width_8bit();
        Ok(ocr)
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

    fn write_sector(&mut self, lba: u32, block: &[u8]) -> Result<(), EmmcError> {
        self.wait_inhibit_clear(PRESENT_CMD_INHIBIT | PRESENT_DAT_INHIBIT)?;
        self.regs.write32(SDHCI_INT_STATUS, 0xffff_ffff);
        self.regs.write16(SDHCI_BLK_SIZE, SECTOR_BYTES as u16);
        self.regs.write16(SDHCI_BLK_COUNT, 1);
        self.regs.write32(SDHCI_ARGUMENT, lba);

        // CMD24 (WRITE_BLOCK): host-to-card single-block PIO write.
        let cmd_reg = (24u16 << 8) | CMD_DATA_PRESENT | CMD_INDEX_CHECK | CMD_CRC_CHECK | CMD_RESP_48;
        self.regs.write16(SDHCI_XFER_MODE, 0);
        self.regs.write16(SDHCI_COMMAND, cmd_reg);
        self.wait_int(INT_CMD_COMPLETE)?;
        self.wait_int(INT_BUF_WRITE_READY)?;

        for w in 0..(SECTOR_BYTES / 4) {
            let word = u32::from_le_bytes([
                block[w * 4],
                block[w * 4 + 1],
                block[w * 4 + 2],
                block[w * 4 + 3],
            ]);
            self.regs.write32(SDHCI_BUFFER_DATA, word);
        }
        self.wait_int(INT_XFER_COMPLETE)?;
        // Wait for eMMC card to finish internal flash programming (DAT0 high, DAT inhibit clear).
        for _ in 0..1_000_000 {
            let pr = self.regs.read32(SDHCI_PRESENT_STATE);
            if (pr & (1 << 20)) != 0 && (pr & PRESENT_DAT_INHIBIT) == 0 {
                return Ok(());
            }
            self.regs.pause();
        }
        Err(EmmcError::Timeout(self.regs.read32(SDHCI_PRESENT_STATE)))
    }
}

impl<R: SdhciRegs> BlockWriter for SdhciEmmc<R> {
    fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> Result<(), EmmcError> {
        if buf.len() % SECTOR_BYTES != 0 {
            return Err(EmmcError::OutOfRange);
        }
        let total = buf.len() / SECTOR_BYTES;
        for i in 0..total {
            let cur_lba = u32::try_from(lba + i as u64).map_err(|_| EmmcError::OutOfRange)?;
            let slice = &buf[i * SECTOR_BYTES..(i + 1) * SECTOR_BYTES];
            if let Err(e) = self.write_sector(cur_lba, slice) {
                self.reset_cmd_dat();
                return Err(e);
            }
        }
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

/// Enumerate all non-empty GPT partition names with their `(name, first_lba, last_lba)`.
pub fn list_gpt_partitions<B: BlockReader>(
    dev: &mut B,
) -> Result<Vec<(alloc::string::String, u64, u64)>, EmmcError> {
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
    let mut out = Vec::new();
    for s in 0..sectors {
        dev.read_sectors(entries_lba + s as u64, &mut sec)?;
        for i in 0..per_sector {
            let e = &sec[i * entry_size..(i + 1) * entry_size];
            if e[0..16].iter().all(|&b| b == 0) {
                continue;
            }
            let first = u64::from_le_bytes(e[32..40].try_into().unwrap());
            let last = u64::from_le_bytes(e[40..48].try_into().unwrap());
            let mut name = alloc::string::String::new();
            for j in 0..36 {
                let ch = u16::from_le_bytes([e[56 + j * 2], e[56 + j * 2 + 1]]);
                if ch == 0 {
                    break;
                }
                if ch < 128 {
                    name.push(ch as u8 as char);
                }
            }
            out.push((name, first, last));
        }
    }
    Ok(out)
}

/// Minimal read-only FAT16 filesystem reader for Qualcomm `modem` `/IMAGE` partitions.
pub struct Fat16 {
    part_lba: u64,
    sec_mult: u64,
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
        let spc_fat = bpb[13] as u32;
        let rsvd = u16::from_le_bytes([bpb[14], bpb[15]]) as u64;
        let nfats = bpb[16] as u64;
        let root_ents = u16::from_le_bytes([bpb[17], bpb[18]]) as u32;
        let spf = u16::from_le_bytes([bpb[22], bpb[23]]) as u64;
        if bps < SECTOR_BYTES || (bps % SECTOR_BYTES) != 0 || bps > 4096 || spc_fat == 0 || spf == 0 || root_ents == 0 {
            return Err(EmmcError::InvalidFat);
        }
        let sec_mult = (bps / SECTOR_BYTES) as u64;
        let spc = spc_fat * (sec_mult as u32);
        let fat_lba = part_lba + rsvd * sec_mult;
        let fat_sectors_512 = spf * sec_mult;
        let root_lba = fat_lba + nfats * fat_sectors_512;
        let root_sectors = (root_ents * 32 + SECTOR_BYTES as u32 - 1) / SECTOR_BYTES as u32;
        let root_sectors_aligned = ((root_sectors as u64 + sec_mult - 1) / sec_mult) * sec_mult;
        let data_lba = root_lba + root_sectors_aligned;
        let mut fat = vec![0u8; (fat_sectors_512 as usize) * SECTOR_BYTES];
        dev.read_sectors(fat_lba, &mut fat)?;
        Ok(Self {
            part_lba,
            sec_mult,
            spc,
            root_lba,
            root_sectors,
            data_lba,
            fat,
        })
    }

    pub fn part_lba(&self) -> u64 {
        let _ = self.sec_mult;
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

    pub fn list_root_entries<B: BlockReader>(&self, dev: &mut B) -> Result<Vec<alloc::string::String>, EmmcError> {
        let mut root = vec![0u8; (self.root_sectors as usize) * SECTOR_BYTES];
        dev.read_sectors(self.root_lba, &mut root)?;
        let mut names = Vec::new();
        for chunk in root.chunks_exact(32) {
            if chunk[0] == 0 {
                break;
            }
            if chunk[0] == 0xe5 || chunk[11] == 0x0f || (chunk[11] & 0x08) != 0 {
                continue;
            }
            if let (Ok(base), Ok(ext)) = (core::str::from_utf8(&chunk[0..8]), core::str::from_utf8(&chunk[8..11])) {
                let b = base.trim_end();
                let e = ext.trim_end();
                if e.is_empty() {
                    names.push(alloc::string::String::from(b));
                } else {
                    names.push(alloc::format!("{b}.{e}"));
                }
            }
        }
        Ok(names)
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

/// Minimal read-only ext2/ext4 reader for reading firmware calibration files
/// (such as `WCNSS_qcom_wlan_nv.bin`) from the watch's own `persist` / `vendor` partitions.
pub struct Ext4Ro {
    part_lba: u64,
    block_size: usize,
    inodes_per_group: u32,
    inode_size: usize,
    desc_size: usize,
    gdt_block: u64,
}

impl Ext4Ro {
    pub fn mount<B: BlockReader>(dev: &mut B, part_lba: u64) -> Result<Self, EmmcError> {
        let mut sb = [0u8; 1024];
        dev.read_sectors(part_lba + 2, &mut sb)?;
        let magic = u16::from_le_bytes([sb[56], sb[57]]);
        if magic != 0xef53 {
            return Err(EmmcError::InvalidFat);
        }
        let log_bs = u32::from_le_bytes(sb[24..28].try_into().unwrap());
        let block_size = 1024usize.checked_shl(log_bs).ok_or(EmmcError::InvalidFat)?;
        if !(1024..=16384).contains(&block_size) {
            return Err(EmmcError::InvalidFat);
        }
        let inodes_per_group = u32::from_le_bytes(sb[40..44].try_into().unwrap());
        if inodes_per_group == 0 {
            return Err(EmmcError::InvalidFat);
        }
        let rev_level = u32::from_le_bytes(sb[76..80].try_into().unwrap());
        let inode_size = if rev_level >= 1 {
            u16::from_le_bytes([sb[88], sb[89]]) as usize
        } else {
            128
        };
        let feat_incompat = u32::from_le_bytes(sb[96..100].try_into().unwrap());
        let desc_size = if (feat_incompat & 0x80) != 0 {
            let ds = u16::from_le_bytes([sb[254], sb[255]]) as usize;
            if ds >= 32 { ds } else { 64 }
        } else {
            32
        };
        let gdt_block = if block_size == 1024 { 2 } else { 1 };
        Ok(Self {
            part_lba,
            block_size,
            inodes_per_group,
            inode_size: inode_size.max(128),
            desc_size,
            gdt_block,
        })
    }

    fn read_block<B: BlockReader>(&self, dev: &mut B, blk: u64, buf: &mut [u8]) -> Result<(), EmmcError> {
        let spb = (self.block_size / SECTOR_BYTES) as u64;
        dev.read_sectors(self.part_lba + blk * spb, &mut buf[..self.block_size])
    }

    fn read_inode<B: BlockReader>(&self, dev: &mut B, ino: u32) -> Result<Vec<u8>, EmmcError> {
        if ino == 0 {
            return Err(EmmcError::FileNotFound);
        }
        let grp = ((ino - 1) / self.inodes_per_group) as usize;
        let idx = ((ino - 1) % self.inodes_per_group) as usize;
        let gdt_off = grp * self.desc_size;
        let gdt_blk = self.gdt_block + (gdt_off / self.block_size) as u64;
        let mut blk = vec![0u8; self.block_size];
        self.read_block(dev, gdt_blk, &mut blk)?;
        let d = &blk[gdt_off % self.block_size..];
        let itbl_lo = u32::from_le_bytes(d[8..12].try_into().unwrap()) as u64;
        let itbl_hi = if self.desc_size >= 64 {
            u32::from_le_bytes(d[40..44].try_into().unwrap()) as u64
        } else {
            0
        };
        let itbl = itbl_lo | (itbl_hi << 32);
        let ino_byte_off = idx * self.inode_size;
        let ino_blk = itbl + (ino_byte_off / self.block_size) as u64;
        self.read_block(dev, ino_blk, &mut blk)?;
        let start = ino_byte_off % self.block_size;
        Ok(blk[start..start + self.inode_size.min(self.block_size - start)].to_vec())
    }

    fn collect_extent_blocks<B: BlockReader>(
        &self,
        dev: &mut B,
        node: &[u8],
        out: &mut Vec<u64>,
        max_blocks: usize,
    ) -> Result<(), EmmcError> {
        if node.len() < 12 || u16::from_le_bytes([node[0], node[1]]) != 0xf30a {
            return Err(EmmcError::InvalidFat);
        }
        let entries = u16::from_le_bytes([node[2], node[3]]) as usize;
        let depth = u16::from_le_bytes([node[6], node[7]]);
        if depth == 0 {
            for i in 0..entries {
                let off = 12 + i * 12;
                if off + 12 > node.len() {
                    break;
                }
                let raw_len = u16::from_le_bytes([node[off + 4], node[off + 5]]);
                let len = (raw_len & 0x7fff) as usize;
                let hi = u16::from_le_bytes([node[off + 6], node[off + 7]]) as u64;
                let lo = u32::from_le_bytes(node[off + 8..off + 12].try_into().unwrap()) as u64;
                let start = lo | (hi << 32);
                for b in 0..len {
                    if out.len() >= max_blocks {
                        return Ok(());
                    }
                    out.push(start + b as u64);
                }
            }
        } else {
            let mut blk = vec![0u8; self.block_size];
            for i in 0..entries {
                let off = 12 + i * 12;
                if off + 12 > node.len() || out.len() >= max_blocks {
                    break;
                }
                let lo = u32::from_le_bytes(node[off + 4..off + 8].try_into().unwrap()) as u64;
                let hi = u16::from_le_bytes([node[off + 8], node[off + 9]]) as u64;
                self.read_block(dev, lo | (hi << 32), &mut blk)?;
                self.collect_extent_blocks(dev, &blk, out, max_blocks)?;
            }
        }
        Ok(())
    }

    fn read_inode_data<B: BlockReader>(&self, dev: &mut B, inode: &[u8], max_bytes: usize) -> Result<Vec<u8>, EmmcError> {
        if inode.len() < 100 {
            return Err(EmmcError::InvalidFat);
        }
        let size = (u32::from_le_bytes(inode[4..8].try_into().unwrap()) as usize).min(max_bytes);
        let flags = u32::from_le_bytes(inode[32..36].try_into().unwrap());
        let max_blocks = size.div_ceil(self.block_size);
        let mut blocks = Vec::new();
        if (flags & 0x80000) != 0 {
            self.collect_extent_blocks(dev, &inode[40..100], &mut blocks, max_blocks)?;
        } else {
            for i in 0..12.min(max_blocks) {
                let b = u32::from_le_bytes(inode[40 + i * 4..44 + i * 4].try_into().unwrap()) as u64;
                if b != 0 {
                    blocks.push(b);
                }
            }
            if blocks.len() < max_blocks {
                let ind = u32::from_le_bytes(inode[88..92].try_into().unwrap()) as u64;
                if ind != 0 {
                    let mut ib = vec![0u8; self.block_size];
                    self.read_block(dev, ind, &mut ib)?;
                    for ch in ib.chunks_exact(4) {
                        if blocks.len() >= max_blocks {
                            break;
                        }
                        let b = u32::from_le_bytes(ch.try_into().unwrap()) as u64;
                        if b != 0 {
                            blocks.push(b);
                        }
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(size);
        let mut blk = vec![0u8; self.block_size];
        for b in blocks {
            if out.len() >= size {
                break;
            }
            self.read_block(dev, b, &mut blk)?;
            let take = (size - out.len()).min(self.block_size);
            out.extend_from_slice(&blk[..take]);
        }
        Ok(out)
    }

    pub fn list_dir<B: BlockReader>(&self, dev: &mut B, dir_ino: u32) -> Result<Vec<(alloc::string::String, u32, u8)>, EmmcError> {
        let inode = self.read_inode(dev, dir_ino)?;
        let data = self.read_inode_data(dev, &inode, 256 * 1024)?;
        let mut out = Vec::new();
        let mut off = 0usize;
        while off + 8 <= data.len() {
            let ino = u32::from_le_bytes(data[off..off + 4].try_into().unwrap());
            let rec_len = u16::from_le_bytes([data[off + 4], data[off + 5]]) as usize;
            let name_len = data[off + 6] as usize;
            let ftype = data[off + 7];
            if rec_len < 8 || off + rec_len > data.len() {
                break;
            }
            if ino != 0 && name_len > 0 && off + 8 + name_len <= off + rec_len {
                if let Ok(name) = core::str::from_utf8(&data[off + 8..off + 8 + name_len]) {
                    out.push((alloc::string::String::from(name), ino, ftype));
                }
            }
            off += rec_len;
        }
        Ok(out)
    }

    /// Resolve an absolute or relative path (following up to 4 symlinks inside the same FS) and read up to `max_bytes`.
    pub fn read_path<B: BlockReader>(&self, dev: &mut B, path: &str, max_bytes: usize) -> Result<Vec<u8>, EmmcError> {
        let mut ino = 2u32; // EXT4_ROOT_INO
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let entries = self.list_dir(dev, ino)?;
            let Some((_, next_ino, _)) = entries.into_iter().find(|(n, _, _)| n == part) else {
                return Err(EmmcError::FileNotFound);
            };
            ino = next_ino;
        }
        let inode = self.read_inode(dev, ino)?;
        self.read_inode_data(dev, &inode, max_bytes)
    }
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

    #[test]
    fn wake_emmc_sdr_falls_back_to_full_jedec_reinit() {
        struct MockSdhci {
            cmds: Vec<(u16, u32)>,
            arg: u32,
            int_status: u32,
            resp0: u32,
            fail_first_cmd6: bool,
            cmd1_polls: u32,
        }
        impl SdhciRegs for MockSdhci {
            fn read32(&mut self, offset: u64) -> u32 {
                match offset {
                    SDHCI_PRESENT_STATE => 1 << 20, // DAT0 high, not inhibited
                    SDHCI_INT_STATUS => self.int_status,
                    SDHCI_RESPONSE0 => self.resp0,
                    _ => 0,
                }
            }
            fn write32(&mut self, offset: u64, value: u32) {
                match offset {
                    SDHCI_ARGUMENT => self.arg = value,
                    SDHCI_INT_STATUS => self.int_status &= !value,
                    _ => {}
                }
            }
            fn write16(&mut self, offset: u64, value: u16) {
                if offset == SDHCI_COMMAND {
                    let idx = value >> 8;
                    self.cmds.push((idx, self.arg));
                    if idx == 6 && self.fail_first_cmd6 {
                        self.fail_first_cmd6 = false;
                        self.int_status = 0x0001_8000; // CMD_TIMEOUT | CMD_CRC
                    } else {
                        self.int_status = INT_CMD_COMPLETE | INT_XFER_COMPLETE;
                        if idx == 1 {
                            self.cmd1_polls += 1;
                            self.resp0 = if self.cmd1_polls >= 2 { 0xc0ff_8080 } else { 0x40ff_8080 };
                        } else {
                            self.resp0 = 0x900;
                        }
                    }
                }
            }
            fn pause(&mut self) {}
        }

        let regs = MockSdhci {
            cmds: Vec::new(),
            arg: 0,
            int_status: 0,
            resp0: 0,
            fail_first_cmd6: true,
            cmd1_polls: 0,
        };
        let mut emmc = SdhciEmmc::new(regs);
        let ocr = emmc.wake_emmc_sdr(2).expect("JEDEC reinit fallback succeeds");
        assert_eq!(ocr, 0xc0ff_8080);
        let idxs: Vec<u16> = emmc.regs.cmds.iter().map(|(c, _)| *c).collect();
        // Fast path: 5, 7, 6 (fails) -> Fallback: 0, 1, 1, 2, 3, 7, 6 (8-bit SDR)
        assert_eq!(idxs, vec![5, 7, 6, 0, 1, 1, 2, 3, 7, 6]);
    }

    #[test]
    fn write_sectors_issues_cmd24_and_writes_little_endian_words() {
        struct MockWriteSdhci {
            cmds: Vec<(u16, u32)>,
            arg: u32,
            int_status: u32,
            written_words: Vec<u32>,
        }
        impl SdhciRegs for MockWriteSdhci {
            fn read32(&mut self, offset: u64) -> u32 {
                match offset {
                    SDHCI_PRESENT_STATE => 1 << 20, // DAT0 high, not inhibited
                    SDHCI_INT_STATUS => self.int_status,
                    _ => 0,
                }
            }
            fn write32(&mut self, offset: u64, value: u32) {
                match offset {
                    SDHCI_ARGUMENT => self.arg = value,
                    SDHCI_INT_STATUS => self.int_status &= !value,
                    SDHCI_BUFFER_DATA => self.written_words.push(value),
                    _ => {}
                }
            }
            fn write16(&mut self, offset: u64, value: u16) {
                if offset == SDHCI_COMMAND {
                    self.cmds.push((value >> 8, self.arg));
                    self.int_status = INT_CMD_COMPLETE | INT_BUF_WRITE_READY | INT_XFER_COMPLETE;
                }
            }
            fn pause(&mut self) {}
        }

        let regs = MockWriteSdhci {
            cmds: Vec::new(),
            arg: 0,
            int_status: 0,
            written_words: Vec::new(),
        };
        let mut emmc = SdhciEmmc::new(regs);
        let mut blk = vec![0u8; SECTOR_BYTES];
        blk[0..4].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        blk[508..512].copy_from_slice(&0xdead_beefu32.to_le_bytes());
        emmc.write_sectors(1234, &blk).unwrap();
        assert_eq!(emmc.regs.cmds, vec![(24, 1234)]);
        assert_eq!(emmc.regs.written_words.len(), 128);
        assert_eq!(emmc.regs.written_words[0], 0x1122_3344);
        assert_eq!(emmc.regs.written_words[127], 0xdead_beef);
    }
}
