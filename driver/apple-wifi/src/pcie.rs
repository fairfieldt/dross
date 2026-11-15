// SPDX-License-Identifier: GPL-2.0-or-later
//! BCM4387 PCIe bring-up and polled MSGbuf transport.
//!
//! Follows Aurora Linux fc0a069587a6588426d9d9a87b6ad45389ef629d brcmfmac
//! (`chip.c` attach/passive/active, `pcie.c` reset/download/rings, `msgbuf.c`,
//! `common.c` preinit). The owner supplies MMIO, config space, one
//! DART-translated DMA region and a clock through [`Bus`]. Interrupts are not
//! used: completion rings are polled.
use crate::{Error, Result, control, event, nvram};
use alloc::{format, string::String, vec::Vec};
use core::fmt;

/// Hardware access supplied by the trusted PCIe owner.
pub trait Bus {
    /// Wi-Fi function configuration space.
    fn cfg_read32(&mut self, offset: u16) -> u32;
    fn cfg_write32(&mut self, offset: u16, value: u32);
    /// BAR0 register window (64 KiB).
    fn reg_read32(&mut self, offset: u32) -> u32;
    fn reg_write32(&mut self, offset: u32, value: u32);
    /// BAR2 device memory (TCM), addressed by chip address.
    fn tcm_read32(&mut self, offset: u32) -> u32;
    fn tcm_write32(&mut self, offset: u32, value: u32);
    fn tcm_read16(&mut self, offset: u32) -> u16;
    fn tcm_write16(&mut self, offset: u32, value: u16);
    fn tcm_read8(&mut self, offset: u32) -> u8;
    fn now_ns(&mut self) -> u64;
    fn sleep_us(&mut self, us: u64);
    fn random(&mut self, out: &mut [u8]);
    /// Order DMA-buffer stores before a following index/doorbell store.
    fn dma_release(&mut self);
    /// Order an index load before following DMA-buffer loads.
    fn dma_acquire(&mut self);
    fn log(&mut self, args: fmt::Arguments<'_>);
    /// Route the function's MSI, as brcmf_pcie_request_irq does after the
    /// rings are set up and before host-ready; the firmware traps if MSI is
    /// switched on once it is running. Without an interrupt, the owner polls.
    fn enable_msi(&mut self) {}
    /// Announce the next step before touching the chip. A native owner may
    /// pause here so an external log reader records the step first.
    fn step(&mut self, what: &str) {
        self.log(format_args!("wifi: step {what}"));
    }
}

macro_rules! log {
    ($bus:expr, $($arg:tt)*) => { $bus.log(format_args!($($arg)*)) };
}

/// One contiguous DMA region, mapped for the device at `iova`.
pub struct Dma {
    va: usize,
    iova: u64,
    len: usize,
    next: usize,
}
impl Dma {
    /// # Safety
    /// `va..va+len` must be a live, exclusively owned, coherent mapping that the
    /// device sees at `iova..iova+len` for the lifetime of this value.
    pub unsafe fn new(va: usize, iova: u64, len: usize) -> Self {
        Self { va, iova, len, next: 0 }
    }
    fn alloc(&mut self, bytes: usize, align: usize) -> Result<usize> {
        let at = (self.next + align - 1) & !(align - 1);
        let end = at.checked_add(bytes).ok_or(Error::Limit)?;
        if end > self.len {
            return Err(Error::Limit);
        }
        self.next = end;
        for i in at..end {
            self.w8(i, 0);
        }
        Ok(at)
    }
    fn iova(&self, off: usize) -> u64 {
        self.iova + off as u64
    }
    fn check(&self, off: usize, n: usize) {
        assert!(off.checked_add(n).is_some_and(|e| e <= self.len), "DMA access out of range");
    }
    fn w8(&self, off: usize, v: u8) {
        self.check(off, 1);
        unsafe { ((self.va + off) as *mut u8).write_volatile(v) }
    }
    fn r8(&self, off: usize) -> u8 {
        self.check(off, 1);
        unsafe { ((self.va + off) as *const u8).read_volatile() }
    }
    fn w16(&self, off: usize, v: u16) {
        self.check(off, 2);
        unsafe { ((self.va + off) as *mut u16).write_volatile(v.to_le()) }
    }
    fn r16(&self, off: usize) -> u16 {
        self.check(off, 2);
        u16::from_le(unsafe { ((self.va + off) as *const u16).read_volatile() })
    }
    fn write(&self, off: usize, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.w8(off + i, *b);
        }
    }
    fn read(&self, off: usize, len: usize) -> Vec<u8> {
        (0..len).map(|i| self.r8(off + i)).collect()
    }
}

/// Firmware set for one board, already selected by the caller.
pub struct Firmware<'a> {
    pub code: &'a [u8],
    /// Normalized NVRAM template (LF-terminated key=value lines).
    pub nvram: &'a [u8],
    pub clm: &'a [u8],
    pub txcap: &'a [u8],
    pub calibration: &'a [u8],
    pub mac: [u8; 6],
}

// Captured hallow EROM (results/apple-m2/20261110-preflight/wifi-otp/), checked
// again at runtime through the chip ID and core identification reads.
const CC: u32 = 0x18000000;
const PCIE2: u32 = 0x18001000;
const CR4: u32 = 0x18030000;
const CR4_WRAP: u32 = 0x18130000;
const D11_WRAPS: [u32; 3] = [0x18131000, 0x18132000, 0x18133000];
const RAMBASE: u32 = 0x740000;

const IOCTL: u32 = 0x408;
const RESET_CTL: u32 = 0x800;
const CPUHALT: u32 = 0x20;
const PHYRESET: u32 = 0x8;
const PHYCLOCKEN: u32 = 0x4;

const BAR0_WINDOW: u16 = 0x80;
const CFG_INTMASK: u16 = 0x94;
const CFG_LINK_STATUS_CTRL: u16 = 0xbc;
const PCIE_ENUM: u32 = 0x2000;
const CONFIGADDR: u32 = 0x120;
const CONFIGDATA: u32 = 0x124;
const MAILBOXINT: u32 = 0xc30;
const MAILBOXMASK: u32 = 0xc34;
const H2D_MAILBOX_0: u32 = 0x140;
const H2D_MAILBOX_1: u32 = 0x144;
const H2D_MAILBOX_0_64: u32 = 0xa20;
const H2D_MAILBOX_1_64: u32 = 0xa24;
const INT_D2H_DB_64: u32 = 0xffff;

const SHARED_DMA_INDEX: u32 = 0x10000;
const SHARED_DMA_2B_IDX: u32 = 0x100000;
const SHARED_USE_MAILBOX: u32 = 0x2000000;
const SHARED_HOSTRDY_DB1: u32 = 0x10000000;
const SHARED_DAR: u32 = 0x80000000;
const HOSTCAP_H2D_ENABLE_HOSTRDY: u32 = 0x400;
const HOSTCAP_DS_NO_OOB_DW: u32 = 0x1000;
const HOSTCAP_H2D_DAR: u32 = 0x10000;

const RING_MAX: [u16; 5] = [64, 2048, 64, 1024, 2048];
const RING_ITEM_V7: [u16; 5] = [40, 32, 24, 24, 40];
const RING_ITEM_PRE_V7: [u16; 5] = [40, 32, 24, 16, 32];
/// The receive post ring is created at full depth, but only this many receive
/// buffers are kept posted (the firmware takes up to 575). With 64, a 15 s iperf3
/// download held all of them (rx_batch_max 64/64): 164 Mb/s, 615 retransmits, pings
/// 83/936 ms. With 256: 691 Mb/s, 5 retransmits, 9.6/20.8 ms (hallow #285 with
/// #2045, results/net-perf-2045/wifi-rx-ab). 192 starved again. With 64 transmit
/// buffers this nearly fills the 1 MB DMA region (0xee440).
pub const RX_BUFFERS: usize = 256;
const RX_BUFFER_BYTES: usize = 2048;
/// Received frames held for the service loop between drains (256 with 64 buffers, as before).
const RX_QUEUE: usize = 4 * RX_BUFFERS;
const CTL_BUFFERS: usize = 8;
const TX_BUFFERS: usize = 64;
const TX_BUFFER_BYTES: usize = 2048;
/// Small transmit buffers, after the full-size ones in the packet ID space: under a download nearly everything
/// hallow sends is a TCP ACK, ping reply or DNS query, and with 64 full-size buffers all 64 sat in flight while
/// netd's frames were dropped (tx_dropped 297164 in 30 s on #285). Those frames are 66-98 bytes; 256 of these
/// fit in what 256 receive buffers leave of the 1 MB DMA region, with room for the flow ring the first send
/// allocates.
const TX_SMALL: usize = 256;
const TX_SMALL_BYTES: usize = 128;
const TX_SLOTS: usize = TX_BUFFERS + TX_SMALL;
const FLOW_ITEMS: u16 = 512;
const FLOW_ITEM_BYTES: u16 = 48;
const CTL_BUFFER_BYTES: usize = 8192;
const IOCTL_PKTID: u32 = 0xfffe;
const IOCTL_MAX: usize = 1518;
/// Packet IDs: control-response buffers 0..8, events 8..16, receive 16..80.
const EVENT_ID0: u32 = CTL_BUFFERS as u32;
const RX_ID0: u32 = 2 * CTL_BUFFERS as u32;

pub const C_UP: u32 = 2;
pub const C_DOWN: u32 = 3;
pub const C_SET_INFRA: u32 = 20;
pub const C_SET_AUTH: u32 = 22;
pub const C_SET_SSID: u32 = 26;
pub const C_GET_REVINFO: u32 = 98;
pub const C_GET_PM: u32 = 85;
pub const C_SET_PM: u32 = 86;
/// BRCMF_C_SET_PM modes.
pub const PM_OFF: u32 = 0;
pub const PM_MAX: u32 = 1;
pub const PM_FAST: u32 = 2;
pub const C_SET_WSEC: u32 = 134;
pub const C_SET_WPA_AUTH: u32 = 165;
pub const C_SET_SCAN_CHANNEL_TIME: u32 = 185;
pub const C_SET_SCAN_UNASSOC_TIME: u32 = 187;

struct Ring {
    /// Offset of the item array in [`Dma`].
    base: usize,
    depth: u16,
    item: u16,
    /// Host-side copy of our own index (write for H2D, read for D2H).
    ours: u16,
    w_idx: u32,
    r_idx: u32,
}

/// A received firmware event: kind, status, reason, peer and payload.
#[derive(Clone, Debug)]
pub struct FwEvent {
    pub kind: u32,
    pub status: u32,
    pub reason: u32,
    pub flags: u16,
    pub interface: u8,
    pub peer: [u8; 6],
    pub data: Vec<u8>,
}

/// Running firmware with initialized common rings.
pub struct Device<B: Bus> {
    pub bus: B,
    dma: Dma,
    pub ramsize: u32,
    pub shared: u32,
    pub version: u8,
    pub flags: u32,
    dar: bool,
    idx_size: u32,
    idx_buf: usize,
    rings: [Ring; 5],
    rx_dataoffset: u32,
    console_buf: u32,
    console_size: u32,
    console_read: u32,
    console_line: Vec<u8>,
    ioctl_buf: usize,
    ctl_bufs: usize,
    event_bufs: usize,
    rx_bufs: usize,
    transaction: u16,
    pending_resp: Option<(u16, i16, Vec<u8>)>,
    pub events: Vec<FwEvent>,
    pub rx_frames: Vec<Vec<u8>>,
    /// Flow-ring index slots after the two common H2D rings.
    flow_w_idx: u32,
    flow_r_idx: u32,
    idx_stride: u32,
    flow: Option<Ring>,
    flow_created: Option<i16>,
    tx_bufs: usize,
    tx_small: usize,
    tx_busy: [bool; TX_SLOTS],
    pub tx_status_errors: u32,
    /// Receive completions handled in one `poll`, at most, since the owner last reset it: near RX_BUFFERS the
    /// firmware held every posted buffer and was dropping frames before the host took them.
    pub rx_batch_max: usize,
    /// Received frames this side threw away: the queue to the service loop was full, or the length did not fit.
    pub rx_host_dropped: u64,
    rx_this_poll: usize,
    pub mac: [u8; 6],
}

struct Chip<'a, B: Bus> {
    bus: &'a mut B,
    /// Announce (and let the owner pace) every backplane access.
    trace: bool,
}
impl<B: Bus> Chip<'_, B> {
    fn window(&mut self, addr: u32) -> u32 {
        let base = addr & !0xfff;
        self.bus.cfg_write32(BAR0_WINDOW, base);
        // Config writes are non-posted but a later posted BAR0 write may pass
        // one; read the window back so the access below reaches this core.
        let actual = self.bus.cfg_read32(BAR0_WINDOW);
        if actual != base {
            log!(self.bus, "wifi: BAR0 window {actual:#x} != {base:#x}");
        }
        addr & 0xfff
    }
    fn read(&mut self, addr: u32) -> u32 {
        let off = self.window(addr);
        let v = self.bus.reg_read32(off);
        if self.trace {
            log!(self.bus, "wifi:   read {addr:#x} = {v:#x}");
        }
        v
    }
    fn write(&mut self, addr: u32, value: u32) {
        if self.trace {
            log!(self.bus, "wifi:   write {addr:#x} = {value:#x}");
        }
        let off = self.window(addr);
        self.bus.reg_write32(off, value)
    }
    fn pcie_read(&mut self, reg: u32) -> u32 {
        self.bus.reg_read32(PCIE_ENUM + reg)
    }
    fn pcie_write(&mut self, reg: u32, value: u32) {
        self.bus.reg_write32(PCIE_ENUM + reg, value)
    }
    fn select(&mut self, base: u32) {
        self.bus.cfg_write32(BAR0_WINDOW, base);
        if self.bus.cfg_read32(BAR0_WINDOW) != base {
            self.bus.cfg_write32(BAR0_WINDOW, base);
        }
    }
    /// brcmf_chip_ai_coredisable
    fn core_disable(&mut self, wrap: u32, prereset: u32, reset: u32) -> Result<()> {
        if self.read(wrap + RESET_CTL) & 1 == 0 {
            self.write(wrap + IOCTL, prereset | 3);
            self.read(wrap + IOCTL);
            self.write(wrap + RESET_CTL, 1);
            self.bus.sleep_us(10);
            let start = self.bus.now_ns();
            while self.read(wrap + RESET_CTL) != 1 {
                if self.bus.now_ns() - start > 300_000 {
                    log!(self.bus, "wifi: core {wrap:#x} reset assert timed out");
                    return Err(Error::TimedOut);
                }
                self.bus.sleep_us(10);
            }
        }
        self.write(wrap + IOCTL, reset | 3);
        self.read(wrap + IOCTL);
        Ok(())
    }
    /// brcmf_chip_ai_resetcore
    fn core_reset(&mut self, wrap: u32, prereset: u32, reset: u32, postreset: u32) -> Result<()> {
        self.core_disable(wrap, prereset, reset)?;
        let mut count = 0;
        while self.read(wrap + RESET_CTL) & 1 != 0 {
            self.write(wrap + RESET_CTL, 0);
            count += 1;
            if count > 50 {
                log!(self.bus, "wifi: core {wrap:#x} reset release did not complete");
                return Err(Error::TimedOut);
            }
            self.bus.sleep_us(40);
        }
        self.write(wrap + IOCTL, postreset | 1);
        self.read(wrap + IOCTL);
        Ok(())
    }
    /// brcmf_chip_cr4_set_passive
    fn set_passive(&mut self) -> Result<()> {
        let halt = self.read(CR4_WRAP + IOCTL) & CPUHALT;
        self.core_reset(CR4_WRAP, halt, CPUHALT, CPUHALT)?;
        for wrap in D11_WRAPS {
            self.core_disable(wrap, PHYRESET | PHYCLOCKEN, PHYCLOCKEN)?;
        }
        Ok(())
    }
    /// brcmf_pcie_reset_device for ChipCommon rev >= 65, PCIe2 rev >= 66, then
    /// the mailbox acknowledgement from brcmf_pcie_buscore_reset.
    fn reset_device(&mut self) {
        self.select(PCIE2);
        let lsc = self.bus.cfg_read32(CFG_LINK_STATUS_CTRL);
        self.bus.cfg_write32(CFG_LINK_STATUS_CTRL, lsc & !3);
        self.select(CC);
        let mask = 0x10000000; // CC_WD_SSRESET_PCIE_F0_EN
        let mut val = self.bus.reg_read32(0x80);
        val &= !0xf0000000;
        val |= mask;
        self.bus.reg_write32(0x80, val);
        val &= !0x0fffffff;
        val |= 4;
        self.bus.reg_write32(0x80, val);
        self.bus.sleep_us(10_000);
        let status = self.bus.reg_read32(0x20) | mask;
        self.bus.reg_write32(0x20, status);
        self.select(PCIE2);
        self.bus.cfg_write32(CFG_LINK_STATUS_CTRL, lsc);
        let mb = self.pcie_read(MAILBOXINT);
        if mb != u32::MAX {
            self.pcie_write(MAILBOXINT, mb);
        }
    }
    /// brcmf_chip_tcm_ramsize
    fn ramsize(&mut self) -> u32 {
        let cap = self.read(CR4 + 4);
        let banks = (cap & 0xf) + ((cap >> 4) & 0xf);
        let mut size = 0;
        for index in 0..banks {
            self.write(CR4 + 0x40, index);
            let info = self.read(CR4 + 0x44);
            size += crate::ram::bank_bytes(info);
        }
        log!(self.bus, "wifi: CR4 cap={cap:#x} banks={banks} ramsize={size:#x}");
        size
    }
}

fn tcm_copy<B: Bus>(bus: &mut B, at: u32, data: &[u8]) {
    let mut chunks = data.chunks_exact(4);
    let mut offset = at;
    for word in &mut chunks {
        bus.tcm_write32(offset, u32::from_le_bytes(word.try_into().unwrap()));
        offset += 4;
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut word = [0u8; 4];
        word[..rest.len()].copy_from_slice(rest);
        bus.tcm_write32(offset, u32::from_le_bytes(word));
    }
}

/// Bring the chip from cold to running firmware with common rings ready.
pub fn start<B: Bus>(mut bus: B, mut dma: Dma, fw: &Firmware<'_>) -> Result<Device<B>> {
    bus.step("read chip ID");
    let mut chip = Chip { bus: &mut bus, trace: false };
    let id = chip.read(CC);
    log!(chip.bus, "wifi: chipid {id:#010x}");
    if id & 0xffff != 0x4387 {
        return Err(Error::Unsupported);
    }
    // Core identity checks against the captured topology.
    let (ioctl, reset) = (chip.read(CR4_WRAP + IOCTL), chip.read(CR4_WRAP + RESET_CTL));
    log!(chip.bus, "wifi: CR4 wrapper ioctl {ioctl:#x} reset {reset:#x}");
    for wrap in D11_WRAPS {
        let (ioctl, reset) = (chip.read(wrap + IOCTL), chip.read(wrap + RESET_CTL));
        log!(chip.bus, "wifi: D11 wrapper {wrap:#x} ioctl {ioctl:#x} reset {reset:#x}");
    }
    chip.bus.step("halt CR4 and disable D11 cores");
    chip.trace = true;
    chip.set_passive()?;
    chip.trace = false;
    let ioctl = chip.read(CR4_WRAP + IOCTL);
    log!(chip.bus, "wifi: passive 1 done; CR4 ioctl {ioctl:#x}");
    chip.bus.step("chip watchdog reset");
    chip.reset_device();
    let id = chip.read(CC);
    log!(chip.bus, "wifi: watchdog reset done; chipid {id:#010x}");
    chip.bus.step("passive after reset");
    chip.set_passive()?;
    let (ioctl, reset) = (chip.read(CR4_WRAP + IOCTL), chip.read(CR4_WRAP + RESET_CTL));
    log!(chip.bus, "wifi: passive 2 done; CR4 ioctl {ioctl:#x} reset {reset:#x}");
    chip.bus.step("CR4 RAM banks");
    let mut ramsize = chip.ramsize();
    if ramsize == 0 || ramsize > crate::ram::MAX_CAPACITY {
        return Err(Error::Unsupported);
    }
    // brcmf_pcie_attach: BAR1 window may not be sized properly.
    chip.select(PCIE2);
    chip.pcie_write(CONFIGADDR, 0x4e0);
    let config = chip.pcie_read(CONFIGDATA);
    chip.pcie_write(CONFIGDATA, config);
    // brcmf_pcie_adjust_ramsize
    if fw.code.len() >= 0x74 && u32::from_le_bytes(fw.code[0x6c..0x70].try_into().unwrap()) == 0x534d4152 {
        ramsize = u32::from_le_bytes(fw.code[0x70..0x74].try_into().unwrap());
        log!(chip.bus, "wifi: firmware ramsize {ramsize:#x}");
    }
    // brcmf_pcie_enter_download_state
    chip.pcie_write(MAILBOXMASK, 0);
    chip.pcie_write(MAILBOXINT, 0xffffffff);
    chip.bus.cfg_write32(CFG_INTMASK, 0);
    chip.pcie_write(CONFIGADDR, 0x814);
    chip.pcie_write(CONFIGDATA, 0xffffffff);
    drop(chip);

    let nvram = nvram::pack_normalized(fw.nvram, fw.mac).map_err(|e| {
        log!(bus, "wifi: NVRAM packing failed {e:?} ({} template bytes)", fw.nvram.len());
        e
    })?;
    if fw.code.len() as u32 + 0x20000 + nvram.len() as u32 > ramsize {
        log!(bus, "wifi: image {} + NVRAM {} does not fit RAM {ramsize:#x}", fw.code.len(), nvram.len());
        return Err(Error::Limit);
    }
    let started = bus.now_ns();
    tcm_copy(&mut bus, RAMBASE, fw.code);
    let resetintr = u32::from_le_bytes(fw.code[..4].try_into().unwrap());
    bus.tcm_write32(RAMBASE + ramsize - 4, 0);
    let mut address = RAMBASE + ramsize - nvram.len() as u32;
    tcm_copy(&mut bus, address, &nvram);
    // brcmf_pcie_add_random_seed: rTLV footer then 256 random bytes below it.
    let footer = address - 8;
    bus.tcm_write32(footer, 0x100);
    bus.tcm_write32(footer + 4, 0xfeedc0de);
    address = footer - 0x100;
    let mut seed = [0u8; 0x100];
    bus.random(&mut seed);
    tcm_copy(&mut bus, address, &seed);
    // Clear the free TCM between firmware and the footers.
    let mut at = (RAMBASE + fw.code.len() as u32 + 3) & !3;
    while at < address {
        bus.tcm_write32(at, 0);
        at += 4;
    }
    // Verify a sample of the image.
    for probe in [0usize, 0x100, fw.code.len() / 2 & !3, (fw.code.len() - 4) & !3] {
        let want = u32::from_le_bytes(fw.code[probe..probe + 4].try_into().unwrap());
        let got = bus.tcm_read32(RAMBASE + probe as u32);
        if got != want {
            log!(bus, "wifi: TCM readback mismatch at {probe:#x}: {got:#x} != {want:#x}");
            return Err(Error::Malformed);
        }
    }
    let written = bus.tcm_read32(RAMBASE + ramsize - 4);
    let elapsed = (bus.now_ns() - started) / 1000;
    log!(bus, "wifi: downloaded code {} bytes, NVRAM {} bytes in {elapsed} us; token {written:#x}; resetintr {resetintr:#x}",
        fw.code.len(), nvram.len());
    // brcmf_chip_cr4_set_active
    bus.step("start CR4");
    bus.tcm_write32(0, resetintr);
    Chip { bus: &mut bus, trace: false }.core_reset(CR4_WRAP, CPUHALT, 0, 0)?;
    log!(bus, "wifi: CR4 released");
    let start = bus.now_ns();
    let shared = loop {
        bus.sleep_us(10_000);
        let value = bus.tcm_read32(RAMBASE + ramsize - 4);
        if value != written {
            break value;
        }
        if bus.now_ns() - start > 5_000_000_000 {
            log!(bus, "wifi: firmware did not publish shared RAM within 5 s");
            return Err(Error::TimedOut);
        }
    };
    let elapsed = (bus.now_ns() - start) / 1_000_000;
    log!(bus, "wifi: firmware up after {elapsed} ms; shared {shared:#x}");
    if shared < RAMBASE || shared >= RAMBASE + ramsize {
        return Err(Error::Malformed);
    }
    let ctl_bufs = dma.alloc(CTL_BUFFERS * CTL_BUFFER_BYTES, 4096)?;
    let event_bufs = dma.alloc(CTL_BUFFERS * CTL_BUFFER_BYTES, 4096)?;
    let rx_bufs = dma.alloc(RX_BUFFERS * RX_BUFFER_BYTES, 4096)?;
    let ioctl_buf = dma.alloc(4096, 4096)?;
    let tx_bufs = dma.alloc(TX_BUFFERS * TX_BUFFER_BYTES, 4096)?;
    let tx_small = dma.alloc(TX_SMALL * TX_SMALL_BYTES, 4096)?;
    let mut device = Device {
        bus,
        dma,
        ramsize,
        shared,
        version: 0,
        flags: 0,
        dar: false,
        idx_size: 0,
        idx_buf: 0,
        rings: core::array::from_fn(|_| Ring { base: 0, depth: 0, item: 0, ours: 0, w_idx: 0, r_idx: 0 }),
        rx_dataoffset: 0,
        console_buf: 0,
        console_size: 0,
        console_read: 0,
        console_line: Vec::new(),
        ioctl_buf,
        ctl_bufs,
        event_bufs,
        rx_bufs,
        transaction: 0,
        pending_resp: None,
        events: Vec::new(),
        rx_frames: Vec::new(),
        flow_w_idx: 0,
        flow_r_idx: 0,
        idx_stride: 0,
        flow: None,
        flow_created: None,
        tx_bufs,
        tx_small,
        tx_busy: [false; TX_SLOTS],
        tx_status_errors: 0,
        rx_batch_max: 0,
        rx_host_dropped: 0,
        rx_this_poll: 0,
        mac: fw.mac,
    };
    device.init_shared()?;
    device.console();
    device.init_rings()?;
    device.post_buffers()?;
    // brcmf_pcie_request_irq, then brcmf_pcie_preinit: interrupt mask and host ready.
    device.bus.enable_msi();
    device.pcie_write(MAILBOXMASK, INT_D2H_DB_64);
    if device.flags & SHARED_HOSTRDY_DB1 != 0 {
        let reg = if device.dar { H2D_MAILBOX_1_64 } else { H2D_MAILBOX_1 };
        device.pcie_write(reg, 1);
    }
    Ok(device)
}

impl<B: Bus> Device<B> {
    fn pcie_write(&mut self, reg: u32, value: u32) {
        self.bus.reg_write32(PCIE_ENUM + reg, value)
    }
    fn tcm32(&mut self, offset: u32) -> u32 {
        self.bus.tcm_read32(offset)
    }
    fn init_shared(&mut self) -> Result<()> {
        let s = self.shared;
        self.flags = self.tcm32(s);
        self.version = (self.flags & 0xff) as u8;
        log!(self.bus, "wifi: shared flags {:#x} version {}", self.flags, self.version);
        if !(5..=7).contains(&self.version) {
            return Err(Error::Unsupported);
        }
        if self.flags & SHARED_DMA_INDEX != 0 {
            self.idx_size = if self.flags & SHARED_DMA_2B_IDX != 0 { 2 } else { 4 };
        }
        let max_rxbufpost = self.bus.tcm_read16(s + 34);
        self.rx_dataoffset = self.tcm32(s + 36);
        let ring_info = self.tcm32(s + 48);
        let console = self.tcm32(s + 20);
        if console != 0 {
            self.console_buf = self.tcm32(console + 8);
            self.console_size = self.tcm32(console + 12);
            self.console_read = 0;
        }
        log!(self.bus, "wifi: max_rxbufpost {max_rxbufpost} rx_dataoffset {} ring_info {ring_info:#x} console {console:#x} buf {:#x} size {}",
            self.rx_dataoffset, self.console_buf, self.console_size);
        if self.version >= 6 {
            let flags2 = self.tcm32(s + 80);
            let flags3 = self.tcm32(s + 108);
            log!(self.bus, "wifi: flags2 {flags2:#x} flags3 {flags3:#x} mailbox {}",
                self.flags & SHARED_USE_MAILBOX != 0);
            let mut host_cap = self.version as u32;
            if self.flags & SHARED_HOSTRDY_DB1 != 0 {
                host_cap |= HOSTCAP_H2D_ENABLE_HOSTRDY;
            }
            if self.flags & SHARED_DAR != 0 {
                host_cap |= HOSTCAP_H2D_DAR;
                self.dar = true;
            }
            host_cap |= HOSTCAP_DS_NO_OOB_DW;
            self.bus.tcm_write32(s + 84, host_cap);
            self.bus.tcm_write32(s + 112, 0);
        }
        Ok(())
    }

    /// Print complete firmware console lines written since the last call.
    pub fn console(&mut self) {
        if self.console_buf == 0 || self.console_size == 0 {
            return;
        }
        let console = self.tcm32(self.shared + 20);
        let write = self.tcm32(console + 16);
        if write >= self.console_size {
            return;
        }
        let mut budget = self.console_size;
        while self.console_read != write && budget > 0 {
            budget -= 1;
            let ch = self.bus.tcm_read8(self.console_buf + self.console_read);
            self.console_read = (self.console_read + 1) % self.console_size;
            if ch == b'\r' {
                continue;
            }
            if ch == b'\n' || self.console_line.len() >= 200 {
                let line = String::from_utf8_lossy(&self.console_line).into_owned();
                log!(self.bus, "wifi-fw: {line}");
                self.console_line.clear();
                if ch == b'\n' {
                    continue;
                }
            }
            self.console_line.push(ch);
        }
    }

    fn init_rings(&mut self) -> Result<()> {
        let info = self.tcm32(self.shared + 48);
        let ringmem = self.tcm32(info);
        let (max_flow, max_sub, max_cmpl) = if self.version >= 6 {
            (self.bus.tcm_read16(info + 52), self.bus.tcm_read16(info + 54), self.bus.tcm_read16(info + 56))
        } else {
            let sub = self.bus.tcm_read16(info + 52);
            (sub - 2, sub, 3)
        };
        log!(self.bus, "wifi: rings: mem {ringmem:#x} flow {max_flow} submit {max_sub} complete {max_cmpl} dma-index {}", self.idx_size);
        if max_flow > 512 || max_sub < 2 || max_cmpl < 3 {
            return Err(Error::Unsupported);
        }
        let (mut h2d_w, mut h2d_r, mut d2h_w, mut d2h_r, stride);
        if self.idx_size != 0 {
            stride = self.idx_size;
            let bytes = (max_sub as u32 + max_cmpl as u32) * stride * 2;
            self.idx_buf = self.dma.alloc(bytes as usize, 4096)?;
            h2d_w = 0;
            h2d_r = h2d_w + max_sub as u32 * stride;
            d2h_w = h2d_r + max_sub as u32 * stride;
            d2h_r = d2h_w + max_cmpl as u32 * stride;
            for (field, offset) in [(20, h2d_w), (28, h2d_r), (36, d2h_w), (44, d2h_r)] {
                let iova = self.dma.iova(self.idx_buf + offset as usize);
                self.bus.tcm_write32(info + field, iova as u32);
                self.bus.tcm_write32(info + field + 4, (iova >> 32) as u32);
            }
        } else {
            stride = 4;
            h2d_w = self.tcm32(info + 4);
            h2d_r = self.tcm32(info + 8);
            d2h_w = self.tcm32(info + 12);
            d2h_r = self.tcm32(info + 16);
        }
        let items = if self.version >= 7 { RING_ITEM_V7 } else { RING_ITEM_PRE_V7 };
        let mut mem = ringmem;
        for id in 0..5 {
            let bytes = RING_MAX[id] as usize * items[id] as usize;
            let base = self.dma.alloc(bytes, 4096)?;
            let iova = self.dma.iova(base);
            self.bus.tcm_write32(mem + 8, iova as u32);
            self.bus.tcm_write32(mem + 12, (iova >> 32) as u32);
            self.bus.tcm_write16(mem + 4, RING_MAX[id]);
            self.bus.tcm_write16(mem + 6, items[id]);
            let (w, r) = if id < 2 { (&mut h2d_w, &mut h2d_r) } else { (&mut d2h_w, &mut d2h_r) };
            self.rings[id] = Ring { base, depth: RING_MAX[id], item: items[id], ours: 0, w_idx: *w, r_idx: *r };
            *w += stride;
            *r += stride;
            mem += 16;
        }
        self.flow_w_idx = h2d_w;
        self.flow_r_idx = h2d_r;
        self.idx_stride = stride;
        // brcmf_pcie_init_scratchbuffers
        let scratch = self.dma.alloc(8, 64)?;
        let ringupd = self.dma.alloc(1024, 64)?;
        let s = self.shared;
        let (a, b) = (self.dma.iova(scratch), self.dma.iova(ringupd));
        self.bus.tcm_write32(s + 56, a as u32);
        self.bus.tcm_write32(s + 60, (a >> 32) as u32);
        self.bus.tcm_write32(s + 52, 8);
        self.bus.tcm_write32(s + 68, b as u32);
        self.bus.tcm_write32(s + 72, (b >> 32) as u32);
        self.bus.tcm_write32(s + 64, 1024);
        log!(self.bus, "wifi: rings ready; DMA used {:#x} of {:#x}", self.dma.next, self.dma.len);
        Ok(())
    }

    fn read_idx(&mut self, addr: u32) -> u16 {
        if self.idx_size == 0 {
            self.bus.tcm_read16(addr)
        } else {
            let v = self.dma.r16(self.idx_buf + addr as usize);
            self.bus.dma_acquire();
            v
        }
    }
    fn write_idx(&mut self, addr: u32, value: u16) {
        if self.idx_size == 0 {
            self.bus.tcm_write16(addr, value)
        } else {
            self.dma.w16(self.idx_buf + addr as usize, value)
        }
    }
    fn ring_bell(&mut self) {
        let reg = if self.dar { H2D_MAILBOX_0_64 } else { H2D_MAILBOX_0 };
        self.pcie_write(reg, 1);
    }
    /// Copy one item into an H2D ring and publish it.
    fn submit(&mut self, id: usize, item: &[u8]) -> Result<()> {
        let (depth, size, w, r_addr, base) = {
            let ring = if id == 5 { self.flow.as_ref().ok_or(Error::Stale)? } else { &self.rings[id] };
            (ring.depth, ring.item, ring.ours, ring.r_idx, ring.base)
        };
        let r = self.read_idx(r_addr);
        if (w + 1) % depth == r {
            return Err(Error::Busy);
        }
        let at = base + w as usize * size as usize;
        self.dma.write(at, item);
        for i in item.len()..size as usize {
            self.dma.w8(at + i, 0);
        }
        let next = (w + 1) % depth;
        let ring = if id == 5 { self.flow.as_mut().unwrap() } else { &mut self.rings[id] };
        ring.ours = next;
        let w_addr = ring.w_idx;
        self.bus.dma_release();
        self.write_idx(w_addr, next);
        self.bus.dma_release();
        self.ring_bell();
        Ok(())
    }
    fn post_ctl(&mut self, kind: u8, id: u32, offset: usize) -> Result<()> {
        let mut item = [0u8; 40];
        item[0] = kind;
        item[4..8].copy_from_slice(&id.to_le_bytes());
        item[8..10].copy_from_slice(&(CTL_BUFFER_BYTES as u16).to_le_bytes());
        item[16..24].copy_from_slice(&self.dma.iova(offset).to_le_bytes());
        self.submit(0, &item)
    }
    fn post_rx(&mut self, index: usize) -> Result<()> {
        let mut item = [0u8; 32];
        item[0] = 0x11; // MSGBUF_TYPE_RXBUF_POST
        item[4..8].copy_from_slice(&(RX_ID0 + index as u32).to_le_bytes());
        item[10..12].copy_from_slice(&(RX_BUFFER_BYTES as u16).to_le_bytes());
        let at = self.rx_bufs + index * RX_BUFFER_BYTES;
        item[24..32].copy_from_slice(&self.dma.iova(at).to_le_bytes());
        self.submit(1, &item)
    }
    fn post_buffers(&mut self) -> Result<()> {
        for i in 0..CTL_BUFFERS {
            self.post_ctl(11, i as u32, self.ctl_bufs + i * CTL_BUFFER_BYTES)?;
            self.post_ctl(13, EVENT_ID0 + i as u32, self.event_bufs + i * CTL_BUFFER_BYTES)?;
        }
        for i in 0..RX_BUFFERS {
            self.post_rx(i)?;
        }
        Ok(())
    }

    /// Clear doorbell status before draining the rings, so that a doorbell
    /// rung while they drain interrupts again. Returns the bits seen.
    pub fn acknowledge_interrupt(&mut self) -> u32 {
        let status = self.bus.reg_read32(PCIE_ENUM + MAILBOXINT);
        if status != 0 && status != u32::MAX {
            self.pcie_write(MAILBOXINT, status);
        }
        status
    }

    /// Drain all completion rings once. Returns the number of items handled.
    pub fn poll(&mut self) -> Result<usize> {
        let mut handled = 0;
        self.rx_this_poll = 0;
        for id in 2..5 {
            loop {
                let (w_addr, r, depth, size, base) = {
                    let ring = &self.rings[id];
                    (ring.w_idx, ring.ours, ring.depth, ring.item, ring.base)
                };
                let w = self.read_idx(w_addr);
                if w == r || w >= depth {
                    break;
                }
                let item = self.dma.read(base + r as usize * size as usize, size as usize);
                self.handle(id, &item)?;
                handled += 1;
                let next = (r + 1) % depth;
                self.rings[id].ours = next;
                let r_addr = self.rings[id].r_idx;
                self.write_idx(r_addr, next);
            }
        }
        if handled != 0 {
            self.bus.dma_release();
        }
        self.rx_batch_max = self.rx_batch_max.max(self.rx_this_poll);
        Ok(handled)
    }

    fn handle(&mut self, ring: usize, item: &[u8]) -> Result<()> {
        let kind = item[0];
        let request = u32::from_le_bytes(item[4..8].try_into().unwrap());
        let status = i16::from_le_bytes(item[8..10].try_into().unwrap());
        match kind {
            0x0c => {
                // IOCTL_CMPLT: payload is in the posted response buffer.
                let len = u16::from_le_bytes(item[12..14].try_into().unwrap()) as usize;
                let transaction = u16::from_le_bytes(item[14..16].try_into().unwrap());
                if request as usize >= CTL_BUFFERS {
                    log!(self.bus, "wifi: ioctl completion with bad buffer {request}");
                    return Err(Error::Malformed);
                }
                let at = self.ctl_bufs + request as usize * CTL_BUFFER_BYTES;
                let data = self.dma.read(at, len.min(CTL_BUFFER_BYTES));
                self.pending_resp = Some((transaction, status, data));
                self.post_ctl(11, request, at)?;
            }
            0x0e => {
                // WL_EVENT
                let len = u16::from_le_bytes(item[12..14].try_into().unwrap()) as usize;
                let index = request.wrapping_sub(EVENT_ID0) as usize;
                if index >= CTL_BUFFERS {
                    log!(self.bus, "wifi: event with bad buffer {request}");
                    return Err(Error::Malformed);
                }
                let at = self.event_bufs + index * CTL_BUFFER_BYTES;
                let start = self.rx_dataoffset as usize;
                let data = self.dma.read(at + start, len.min(CTL_BUFFER_BYTES - start));
                self.post_ctl(13, request, at)?;
                self.event(&data);
            }
            0x0a => {} // IOCTLPTR_REQ_ACK
            0x04 => {
                // FLOW_RING_CREATE_CMPLT
                let ring = u16::from_le_bytes(item[10..12].try_into().unwrap());
                log!(self.bus, "wifi: flow ring {ring} create status {status}");
                self.flow_created = Some(status);
            }
            0x10 => {
                // TX_STATUS: request ID is the TX packet ID plus one.
                let index = request.wrapping_sub(1) as usize;
                if index >= TX_SLOTS || !self.tx_busy[index] {
                    log!(self.bus, "wifi: tx status for unknown packet {request}");
                    return Err(Error::Malformed);
                }
                self.tx_busy[index] = false;
                if status != 0 {
                    self.tx_status_errors += 1;
                }
            }
            0x12 => {
                // RX_CMPLT
                let len = u16::from_le_bytes(item[14..16].try_into().unwrap()) as usize;
                let offset = u16::from_le_bytes(item[16..18].try_into().unwrap()) as usize;
                let index = request.wrapping_sub(RX_ID0) as usize;
                if index >= RX_BUFFERS {
                    log!(self.bus, "wifi: rx completion with bad buffer {request}");
                    return Err(Error::Malformed);
                }
                let at = self.rx_bufs + index * RX_BUFFER_BYTES;
                let start = if offset != 0 { offset } else { self.rx_dataoffset as usize };
                self.rx_this_poll += 1;
                if start + len <= RX_BUFFER_BYTES && self.rx_frames.len() < RX_QUEUE {
                    let frame = self.dma.read(at + start, len);
                    self.rx_frames.push(frame);
                } else {
                    self.rx_host_dropped += 1;
                }
                self.post_rx(index)?;
            }
            0x01 | 0x02 => {
                log!(self.bus, "wifi: ring {ring} status message type {kind:#x} status {status} item {:02x?}", &item[..16]);
            }
            _ => {
                log!(self.bus, "wifi: ring {ring} unhandled message type {kind:#x} status {status}");
            }
        }
        Ok(())
    }

    fn event(&mut self, data: &[u8]) {
        // Ethernet header (14), Broadcom header (10), then the event message.
        if data.len() < 24 + event::MESSAGE_BYTES || data[12..14] != [0x88, 0x6c] {
            log!(self.bus, "wifi: short or foreign event frame ({} bytes)", data.len());
            return;
        }
        let msg = &data[24..];
        let len = u32::from_be_bytes(msg[20..24].try_into().unwrap()) as usize;
        let body = &msg[..(event::MESSAGE_BYTES + len).min(msg.len())];
        match event::Event::decode(body) {
            Ok(e) => {
                if self.events.len() < 512 {
                    self.events.push(FwEvent {
                        kind: e.kind,
                        status: e.status,
                        reason: e.reason,
                        flags: e.flags,
                        interface: e.interface,
                        peer: e.peer,
                        data: e.data.to_vec(),
                    });
                }
            }
            Err(err) => log!(self.bus, "wifi: event decode {err:?} ({} bytes)", data.len()),
        }
    }

    /// Run one firmware ioctl. `data` is the request; the response replaces it,
    /// up to `out_len` bytes. Returns the firmware status.
    pub fn ioctl(&mut self, interface: u8, command: u32, data: &[u8], out_len: usize) -> Result<Vec<u8>> {
        let len = data.len().max(out_len).min(IOCTL_MAX);
        if data.len() > IOCTL_MAX {
            return Err(Error::Limit);
        }
        self.dma.write(self.ioctl_buf, data);
        for i in data.len()..len {
            self.dma.w8(self.ioctl_buf + i, 0);
        }
        self.transaction = self.transaction.wrapping_add(1).max(1);
        let request = control::Ioctl {
            interface,
            command,
            input_len: len as u16,
            output_len: len as u16,
            input_iova: self.dma.iova(self.ioctl_buf),
        }
        .encode(self.transaction)?;
        debug_assert_eq!(u32::from_le_bytes(request[4..8].try_into().unwrap()), IOCTL_PKTID);
        self.pending_resp = None;
        self.submit(0, &request)?;
        let start = self.bus.now_ns();
        loop {
            self.poll()?;
            if let Some((transaction, status, data)) = self.pending_resp.take() {
                if transaction != self.transaction {
                    log!(self.bus, "wifi: stale ioctl completion {transaction}");
                    continue;
                }
                if status != 0 {
                    return Err(Error::Firmware(status));
                }
                let mut data = data;
                data.truncate(out_len);
                return Ok(data);
            }
            if self.bus.now_ns() - start > 2_000_000_000 {
                self.console();
                log!(self.bus, "wifi: ioctl {command} timed out");
                return Err(Error::TimedOut);
            }
            self.bus.sleep_us(200);
        }
    }
    pub fn get_var(&mut self, name: &str, params: &[u8], out_len: usize) -> Result<Vec<u8>> {
        let request = control::iovar(name, params)?;
        let out = request.len().max(out_len);
        self.ioctl(0, control::GET_VAR, &request, out)
    }
    pub fn set_var(&mut self, name: &str, value: &[u8]) -> Result<()> {
        let request = control::iovar(name, value)?;
        self.ioctl(0, control::SET_VAR, &request, 0).map(|_| ())
    }
    pub fn set_int(&mut self, command: u32, value: u32) -> Result<()> {
        self.ioctl(0, command, &value.to_le_bytes(), 0).map(|_| ())
    }
    /// brcmf_cfg80211_set_power_mgmt: PM_FAST (the radio sleeps between
    /// beacons and wakes for traffic, returning to sleep after
    /// `pm2_sleep_ret`, which brcmfmac caps at 2 s) or PM_OFF (always awake).
    pub fn set_power_save(&mut self, on: bool) -> Result<()> {
        self.set_int(C_SET_PM, if on { PM_FAST } else { PM_OFF })?;
        if on {
            self.set_var("pm2_sleep_ret", &2000u32.to_le_bytes())?;
        }
        Ok(())
    }
    pub fn power_mode(&mut self) -> Result<u32> {
        let v = self.ioctl(0, C_GET_PM, &[0; 4], 4)?;
        Ok(u32::from_le_bytes(v.get(..4).ok_or(Error::Truncated)?.try_into().unwrap()))
    }
    pub fn get_var_u32(&mut self, name: &str) -> Result<u32> {
        let v = self.get_var(name, &[], 4)?;
        Ok(u32::from_le_bytes(v.get(..4).ok_or(Error::Truncated)?.try_into().unwrap()))
    }

    /// brcmf_c_download_blob
    fn download_blob(&mut self, data: &[u8], load: &str, status: &str) -> Result<()> {
        const CHUNK: usize = 1400;
        let mut flag: u16 = 0x0002; // DL_BEGIN
        let mut chunks = data.chunks(CHUNK).peekable();
        while let Some(chunk) = chunks.next() {
            if chunks.peek().is_none() {
                flag |= 0x0004; // DL_END
            }
            let mut buf = Vec::with_capacity(12 + chunk.len());
            buf.extend_from_slice(&(flag | (1 << 12)).to_le_bytes());
            buf.extend_from_slice(&2u16.to_le_bytes()); // DL_TYPE_CLM
            buf.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(chunk);
            if let Err(e) = self.set_var(load, &buf) {
                let state = self.get_var_u32(status);
                log!(self.bus, "wifi: {load} failed {e:?}; {status}={state:?}");
                return Err(e);
            }
            flag &= !0x0002;
        }
        Ok(())
    }

    /// brcmf_c_preinit_dcmds subset: MAC, revinfo, CLM, txcap, calibration,
    /// version, power-save off, scan timing.
    pub fn preinit(&mut self, fw: &Firmware<'_>) -> Result<String> {
        self.set_var("cur_etheraddr", &fw.mac)?;
        let mac = self.get_var("cur_etheraddr", &[], 6)?;
        log!(self.bus, "wifi: cur_etheraddr {:02x?}:xx:xx:xx", mac.get(..3).unwrap_or(&[]));
        match self.ioctl(0, C_GET_REVINFO, &[0; 68], 68) {
            Ok(rev) if rev.len() >= 68 => {
                let w = |i: usize| u32::from_le_bytes(rev[i * 4..i * 4 + 4].try_into().unwrap());
                log!(self.bus, "wifi: revinfo vendor {:#x} device {:#x} radiorev {:#x} chip {:#x} rev {} corerev {} boardid {:#x} ucode {:#x}",
                    w(0), w(1), w(2), w(3), w(4), w(5), w(6), w(9));
            }
            other => log!(self.bus, "wifi: revinfo {other:?}"),
        }
        self.download_blob(fw.clm, "clmload", "clmload_status")?;
        log!(self.bus, "wifi: CLM loaded ({} bytes)", fw.clm.len());
        if !fw.txcap.is_empty() {
            self.download_blob(fw.txcap, "txcapload", "txcapload_status")?;
            log!(self.bus, "wifi: txcap loaded ({} bytes)", fw.txcap.len());
        }
        if !fw.calibration.is_empty() {
            self.download_blob(fw.calibration, "calload", "calload_status")?;
            log!(self.bus, "wifi: calibration loaded ({} bytes)", fw.calibration.len());
        }
        match self.get_var("cap", &[], 512) {
            Ok(cap) => {
                let text = String::from_utf8_lossy(cap.split(|&b| b == 0).next().unwrap_or(&[])).into_owned();
                log!(self.bus, "wifi: cap {}", text.trim());
            }
            Err(e) => log!(self.bus, "wifi: cap {e:?}"),
        }
        let ver = self.get_var("ver", &[], 256)?;
        let ver = String::from_utf8_lossy(ver.split(|&b| b == 0).next().unwrap_or(&[])).trim().into();
        log!(self.bus, "wifi: firmware {ver}");
        if let Ok(clm) = self.get_var("clmver", &[], 256) {
            let text = String::from_utf8_lossy(clm.split(|&b| b == 0).next().unwrap_or(&[])).replace('\n', " ");
            log!(self.bus, "wifi: clmver {}", text.trim());
        }
        self.set_var("mpc", &1u32.to_le_bytes())?;
        self.set_int(C_SET_SCAN_CHANNEL_TIME, 40)?;
        self.set_int(C_SET_SCAN_UNASSOC_TIME, 40)?;
        Ok(ver)
    }

    /// Enable the given firmware events in addition to those already enabled.
    pub fn enable_events(&mut self, kinds: &[u32]) -> Result<()> {
        for len in [32usize, 26, 24, 18] {
            if let Ok(mut mask) = self.get_var("event_msgs", &[], len) {
                if mask.len() < len {
                    mask.resize(len, 0);
                }
                for &k in kinds {
                    let k = k as usize;
                    if k / 8 < len {
                        mask[k / 8] |= 1 << (k % 8);
                    }
                }
                self.set_var("event_msgs", &mask)?;
                log!(self.bus, "wifi: event mask ({len} bytes) set");
                return Ok(());
            }
        }
        Err(Error::Unsupported)
    }

    /// Wait for events until `done` returns true or the timeout passes.
    /// Events from index `from` on are offered to `done`.
    pub fn wait_events(&mut self, from: usize, timeout_ns: u64, mut done: impl FnMut(&FwEvent) -> bool) -> Result<bool> {
        let start = self.bus.now_ns();
        let mut seen = from;
        loop {
            self.poll()?;
            while seen < self.events.len() {
                let finished = done(&self.events[seen]);
                seen += 1;
                if finished {
                    return Ok(true);
                }
            }
            if self.bus.now_ns() - start > timeout_ns {
                return Ok(false);
            }
            self.bus.sleep_us(1000);
        }
    }

    /// brcmf_msgbuf_flowring_create for the station's single priority-0 ring.
    fn create_flow(&mut self, da: [u8; 6]) -> Result<()> {
        let bytes = FLOW_ITEMS as usize * FLOW_ITEM_BYTES as usize;
        let base = self.dma.alloc(bytes, 4096)?;
        self.flow = Some(Ring {
            base,
            depth: FLOW_ITEMS,
            item: FLOW_ITEM_BYTES,
            ours: 0,
            w_idx: self.flow_w_idx,
            r_idx: self.flow_r_idx,
        });
        self.write_idx(self.flow_w_idx, 0);
        let mut item = [0u8; 40];
        item[0] = 0x03; // MSGBUF_TYPE_FLOW_RING_CREATE
        item[8..14].copy_from_slice(&da);
        item[14..20].copy_from_slice(&self.mac);
        item[20] = 0; // tid for priority 0
        item[22..24].copy_from_slice(&2u16.to_le_bytes()); // flowid 0 + FLOWRING_IDSTART
        item[28..30].copy_from_slice(&FLOW_ITEMS.to_le_bytes());
        item[30..32].copy_from_slice(&FLOW_ITEM_BYTES.to_le_bytes());
        item[32..40].copy_from_slice(&self.dma.iova(base).to_le_bytes());
        self.flow_created = None;
        self.submit(0, &item)?;
        let start = self.bus.now_ns();
        while self.flow_created.is_none() {
            self.poll()?;
            if self.bus.now_ns() - start > 2_000_000_000 {
                return Err(Error::TimedOut);
            }
            self.bus.sleep_us(200);
        }
        match self.flow_created {
            Some(0) => Ok(()),
            Some(status) => {
                self.flow = None;
                Err(Error::Firmware(status))
            }
            None => unreachable!(),
        }
    }

    /// Queue one Ethernet II frame for transmission.
    /// TX buffers the firmware has not completed yet.
    pub fn tx_in_flight(&self) -> usize {
        self.tx_busy.iter().filter(|b| **b).count()
    }
    pub fn send(&mut self, frame: &[u8]) -> Result<()> {
        if frame.len() < 14 || frame.len() > TX_BUFFER_BYTES {
            return Err(Error::Malformed);
        }
        if self.flow.is_none() {
            let mut da = [0u8; 6];
            da.copy_from_slice(&frame[..6]);
            self.create_flow(da)?;
        }
        // A frame that fits takes a small buffer first; a full-size one only a full-size buffer.
        let small = frame.len() <= TX_SMALL_BYTES;
        let free = |busy: &[bool; TX_SLOTS]| {
            let big = || busy[..TX_BUFFERS].iter().position(|b| !b);
            if small { busy[TX_BUFFERS..].iter().position(|b| !b).map(|i| TX_BUFFERS + i).or_else(big) } else { big() }
        };
        let index = match free(&self.tx_busy) {
            Some(i) => i,
            None => {
                self.poll()?;
                free(&self.tx_busy).ok_or(Error::Busy)?
            }
        };
        let at = if index < TX_BUFFERS {
            self.tx_bufs + index * TX_BUFFER_BYTES
        } else {
            self.tx_small + (index - TX_BUFFERS) * TX_SMALL_BYTES
        };
        self.dma.write(at, frame);
        let mut item = [0u8; 48];
        item[0] = 0x0f; // MSGBUF_TYPE_TX_POST
        item[4..8].copy_from_slice(&(index as u32 + 1).to_le_bytes());
        item[8..22].copy_from_slice(&frame[..14]);
        item[22] = 0x01; // 802.3 frame, priority 0
        item[23] = 1;
        item[32..40].copy_from_slice(&self.dma.iova(at + 14).to_le_bytes());
        item[42..44].copy_from_slice(&((frame.len() - 14) as u16).to_le_bytes());
        self.tx_busy[index] = true;
        if let Err(e) = self.submit(5, &item) {
            self.tx_busy[index] = false;
            return Err(e);
        }
        Ok(())
    }

    /// Clear the DMA region tail used for scratch work. Exposes DMA for tests.
    pub fn dma_used(&self) -> (usize, usize) {
        (self.dma.next, self.dma.len)
    }
}

/// Summary of one scanned BSS.
#[derive(Clone, Debug)]
pub struct Seen {
    pub ssid: Vec<u8>,
    pub bssid: [u8; 6],
    pub rssi: i16,
    pub chanspec: u16,
    pub capability: u16,
    pub security: Option<String>,
    /// Information elements from the scan result.
    pub ies: Vec<u8>,
    /// Control channel (brcmf_bss_info_le ctl_ch), 0 if not reported.
    pub control_channel: u8,
}
impl Seen {
    /// The shared control API's view of this BSS.
    pub fn bss(&self) -> Option<oscar_wifi_control::Bss> {
        use oscar_wifi_control::{Bss, Security as S, Ssid};
        let rsn = parse_rsn(&self.ies);
        let security = match rsn {
            None if self.capability & 0x10 == 0 => S::Open,
            Some(r) if r.akm.contains(&AKM_PSK) && r.pairwise.contains(&SUITE_CCMP) => S::Wpa2PersonalCcmp,
            _ => S::OtherProtected,
        };
        Some(Bss {
            bssid: self.bssid,
            ssid: Ssid::new(&self.ssid).ok()?,
            frequency_mhz: crate::scan::frequency(self.chanspec, self.control_channel).ok()?,
            signal_dbm: self.rssi,
            security,
        })
    }
}

/// Run one active escan and collect results. Requires the interface up and
/// ESCAN_RESULT events enabled.
pub fn escan<B: Bus>(dev: &mut Device<B>, timeout_ns: u64) -> Result<Vec<Seen>> {
    // brcmf_feat_attach: scan_ver selects the escan parameter layout.
    let major = match dev.get_var("scan_ver", &[], 6) {
        Ok(v) if v.len() >= 6 => u16::from_le_bytes([v[4], v[5]]),
        other => {
            log!(dev.bus, "wifi: scan_ver {other:?}; using version 1");
            1
        }
    };
    log!(dev.bus, "wifi: scan_ver major {major}");
    let sync_id: u16 = 0x1234;
    let params = crate::scan::passive_request(crate::scan::Version::from_observed_major(major)?, sync_id)?;
    let first = dev.events.len();
    dev.set_var("escan", &params)?;
    let done = dev.wait_events(first, timeout_ns, |e| e.kind == event::ESCAN_RESULT && e.status != 8)?;
    let mut seen: Vec<Seen> = Vec::new();
    let mut final_status = None;
    let mut decode_errors = 0;
    for e in &dev.events[first..] {
        if e.kind != event::ESCAN_RESULT {
            continue;
        }
        if e.status != 8 {
            final_status = Some(e.status);
            continue;
        }
        let security = match crate::scan::PartialScan::decode(&e.data, sync_id) {
            Ok(p) => Some(alloc::format!("{:?} {}MHz", p.bss.security, p.bss.frequency_mhz)),
            Err(err) => {
                decode_errors += 1;
                if decode_errors <= 3 {
                    log!(dev.bus, "wifi: scan result decode {err:?} ({} bytes)", e.data.len());
                }
                None
            }
        };
        // brcmf_escan_result_le: buflen, version, sync_id, bss_count, bss_info
        let d = &e.data;
        if d.len() < 12 + 124 {
            continue;
        }
        let bss = &d[12..];
        let mut bssid = [0u8; 6];
        bssid.copy_from_slice(&bss[8..14]);
        let capability = u16::from_le_bytes(bss[16..18].try_into().unwrap());
        let ssid_len = (bss[18] as usize).min(32);
        let ssid = bss[19..19 + ssid_len].to_vec();
        let chanspec = u16::from_le_bytes(bss[72..74].try_into().unwrap());
        let rssi = i16::from_le_bytes(bss[78..80].try_into().unwrap());
        let ie_offset = u16::from_le_bytes(bss[116..118].try_into().unwrap()) as usize;
        let ie_len = u32::from_le_bytes(bss[120..124].try_into().unwrap()) as usize;
        let ies = bss.get(ie_offset..ie_offset.saturating_add(ie_len)).unwrap_or(&[]).to_vec();
        let control_channel = bss[88];
        if let Some(s) = seen.iter_mut().find(|s| s.bssid == bssid) {
            s.rssi = s.rssi.max(rssi);
        } else {
            seen.push(Seen { ssid, bssid, rssi, chanspec, capability, security, ies, control_channel });
        }
    }
    log!(dev.bus, "wifi: escan finished={done} status={final_status:?} unique BSS {} decode errors {decode_errors}", seen.len());
    // Scan results are summarized above; drop their events to bound memory.
    dev.events.retain_mut({
        let mut index = 0;
        move |e| {
            index += 1;
            index <= first || e.kind != event::ESCAN_RESULT
        }
    });
    Ok(seen)
}

/// Station security for [`join`]; secrets are passed through to firmware.
#[derive(Clone, Copy)]
pub enum Security<'a> {
    Open,
    /// WPA2-Personal, 8..63 byte passphrase; the host derives the PMK and
    /// passes it raw (brcmf_set_pmk).
    Wpa2Psk(&'a [u8]),
    /// WPA3-Personal SAE; the WCC vendor path passes the password with
    /// BRCMF_WSEC_PASSPHRASE (wcc/core.c brcmf_wcc_set_sae_pwd).
    Wpa3Sae(&'a [u8]),
}

/// The parts of an RSN element that select the join configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rsn {
    pub group: u32,
    pub pairwise: Vec<u32>,
    pub akm: Vec<u32>,
    pub caps: u16,
}
const SUITE_TKIP: u32 = 0x000fac02;
const SUITE_CCMP: u32 = 0x000fac04;
const AKM_PSK: u32 = 0x000fac02;
const AKM_PSK_SHA256: u32 = 0x000fac06;
pub const AKM_SAE: u32 = 0x000fac08;

/// The first RSN element (ID 48) in `ies`.
pub fn parse_rsn(ies: &[u8]) -> Option<Rsn> {
    let mut at = 0;
    while at + 2 <= ies.len() {
        let (id, len) = (ies[at], ies[at + 1] as usize);
        let body = ies.get(at + 2..at + 2 + len)?;
        if id == 48 {
            let suite = |b: &[u8]| u32::from_be_bytes(b.try_into().unwrap());
            let mut p = 2; // version
            let group = suite(body.get(p..p + 4)?);
            p += 4;
            let list = |p: &mut usize| -> Option<Vec<u32>> {
                let n = u16::from_le_bytes(body.get(*p..*p + 2)?.try_into().ok()?) as usize;
                *p += 2;
                let v = (0..n).map(|i| body.get(*p + 4 * i..*p + 4 * i + 4).map(suite)).collect::<Option<Vec<_>>>()?;
                *p += 4 * n;
                Some(v)
            };
            let pairwise = list(&mut p)?;
            let akm = list(&mut p)?;
            let caps = body.get(p..p + 2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).unwrap_or(0);
            return Some(Rsn { group, pairwise, akm, caps });
        }
        at += 2 + len;
    }
    None
}

/// Outcome of a join attempt, from firmware events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joined {
    /// Association succeeded and, for protected networks, the firmware
    /// supplicant completed the 4-way handshake.
    Authorized,
    Failed { event: u32, status: u32, reason: u32 },
    TimedOut,
}

const E_SET_SSID: u32 = 0;
const E_LINK: u32 = 16;
const E_PSK_SUP: u32 = 46;
const E_DEAUTH: u32 = 5;
const E_DEAUTH_IND: u32 = 6;
const E_DISASSOC_IND: u32 = 12;
const FWSUP_COMPLETED: u32 = 6;

/// brcmf_cfg80211_connect for a single SSID with firmware supplicant offload.
pub fn join<B: Bus>(dev: &mut Device<B>, ssid: &[u8], security: Security<'_>, ap: Option<&Rsn>, timeout_ns: u64) -> Result<Joined> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err(Error::Malformed);
    }
    let secured = !matches!(security, Security::Open);
    match security {
        Security::Wpa2Psk(p) if !(8..=63).contains(&p.len()) => return Err(Error::Malformed),
        Security::Wpa3Sae(p) if p.is_empty() || p.len() > 128 => return Err(Error::Malformed),
        _ => {}
    }
    // Choose AKM, ciphers and management-frame protection from the AP's RSN.
    let sae = matches!(security, Security::Wpa3Sae(_));
    let (akm, wpa_auth, auth) = if sae {
        (AKM_SAE, 0x40000u32, 3u32)
    } else if ap.is_some_and(|r| !r.akm.contains(&AKM_PSK) && r.akm.contains(&AKM_PSK_SHA256)) {
        (AKM_PSK_SHA256, 0x8000, 0)
    } else {
        (AKM_PSK, 0x80, 0)
    };
    let group = ap.map(|r| r.group).unwrap_or(SUITE_CCMP);
    let mut wsec = if secured { 4u32 } else { 0 };
    if secured && group == SUITE_TKIP {
        wsec |= 2;
    }
    let ap_caps = ap.map(|r| r.caps).unwrap_or(0);
    let mfp: u32 = if sae || ap_caps & 0x40 != 0 { 2 } else if ap_caps & 0x80 != 0 { 1 } else { 0 };
    if let Some(r) = ap {
        log!(dev.bus, "wifi: AP RSN group {:08x} pairwise {:08x?} akm {:08x?} caps {:#06x}", r.group, r.pairwise, r.akm, r.caps);
    }
    if secured {
        // Our RSN element for the association and 4-way message 2 (wpaie).
        let caps: u16 = match mfp { 2 => 0xc0, 1 => 0x80, _ => 0 };
        let mut ie = alloc::vec![48u8, 0, 1, 0];
        ie.extend_from_slice(&group.to_be_bytes());
        ie.extend_from_slice(&1u16.to_le_bytes());
        ie.extend_from_slice(&SUITE_CCMP.to_be_bytes());
        ie.extend_from_slice(&1u16.to_le_bytes());
        ie.extend_from_slice(&akm.to_be_bytes());
        ie.extend_from_slice(&caps.to_le_bytes());
        ie[1] = (ie.len() - 2) as u8;
        log!(dev.bus, "wifi: join wpa_auth {wpa_auth:#x} auth {auth} wsec {wsec} mfp {mfp} wpaie {:02x?}", ie);
        if let Err(e) = dev.set_var("wpaie", &ie) {
            log!(dev.bus, "wifi: wpaie not accepted: {e:?}");
        }
    }
    dev.set_var("wpa_auth", &wpa_auth.to_le_bytes())?;
    dev.set_var("auth", &auth.to_le_bytes())?;
    dev.set_var("wsec", &wsec.to_le_bytes())?;
    if secured {
        if let Err(e) = dev.set_var("mfp", &mfp.to_le_bytes()) {
            log!(dev.bus, "wifi: mfp {mfp} not accepted: {e:?}");
            if mfp == 2 {
                return Err(e);
            }
        }
    }
    dev.set_var("sup_wpa", &(secured as u32).to_le_bytes())?;
    match security {
        Security::Open => {}
        Security::Wpa2Psk(p) => {
            // brcmf_set_pmk: raw 32-byte PMK, flags 0, in the 262-byte
            // brcmf_wsec_pmk_le.
            let mut pmk = crate::pmk::wpa2_pmk(p, ssid);
            let command = control::PmkCommand::new(&pmk);
            pmk.fill(0);
            dev.ioctl(0, control::SET_WSEC_PMK, command.bytes(), 0)?;
        }
        Security::Wpa3Sae(p) => {
            // brcmf_set_wsec(..., BRCMF_WSEC_PASSPHRASE) in the 262-byte struct.
            let mut command = alloc::vec![0u8; 262];
            command[..2].copy_from_slice(&(p.len() as u16).to_le_bytes());
            command[2..4].copy_from_slice(&1u16.to_le_bytes());
            command[4..4 + p.len()].copy_from_slice(p);
            let result = dev.ioctl(0, control::SET_WSEC_PMK, &command, 0);
            command.fill(0);
            result?;
        }
    }
    // brcmf_join_params: ssid_le, then assoc params with broadcast BSSID and
    // no channel list.
    let mut params = [0u8; 48];
    params[..4].copy_from_slice(&(ssid.len() as u32).to_le_bytes());
    params[4..4 + ssid.len()].copy_from_slice(ssid);
    params[36..42].fill(0xff);
    let first = dev.events.len();
    dev.ioctl(0, C_SET_SSID, &params, 0)?;
    let (mut associated, mut keyed) = (false, !secured);
    let mut failure = None;
    let done = dev.wait_events(first, timeout_ns, |e| {
        match (e.kind, e.status) {
            (E_SET_SSID, 0) => associated = true,
            (E_SET_SSID, _) => failure = Some((e.kind, e.status, e.reason)),
            (E_PSK_SUP, FWSUP_COMPLETED) => keyed = true,
            (E_PSK_SUP, _) => failure = Some((e.kind, e.status, e.reason)),
            (E_DEAUTH | E_DEAUTH_IND | E_DISASSOC_IND, _) => failure = Some((e.kind, e.status, e.reason)),
            (E_LINK, 3) => failure = Some((e.kind, e.status, e.reason)),
            _ => {}
        }
        failure.is_some() || (associated && keyed)
    })?;
    for e in &dev.events[first..] {
        log!(dev.bus, "wifi: join event kind={} status={} reason={} flags={:#x}", e.kind, e.status, e.reason, e.flags);
    }
    Ok(match (done, failure) {
        (_, Some((event, status, reason))) => Joined::Failed { event, status, reason },
        (true, None) => Joined::Authorized,
        (false, None) => Joined::TimedOut,
    })
}

/// One-line summary without the network name.
pub fn describe(seen: &Seen) -> String {
    format!("ssid_len={} rssi={} chanspec={:#06x} cap={:#06x} security={:?}",
        seen.ssid.len(), seen.rssi, seen.chanspec, seen.capability, seen.security)
}

#[cfg(test)]
#[path = "pcie_tests.rs"]
mod tests;
