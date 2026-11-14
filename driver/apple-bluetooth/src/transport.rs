// SPDX-License-Identifier: GPL-2.0-or-later
//! Firmware boot, the shared rings and HCI packets over them. Names and
//! sequence follow `hci_bcm4377.c`; the interrupt handler's work is done by
//! [`Device::poll`].
use crate::{Error, Result, otp};
use alloc::{collections::VecDeque, vec::Vec};
use core::fmt;

/// Hardware access supplied by the PCIe owner. Offsets are within the
/// Bluetooth function's configuration space, BAR0 and BAR2.
pub trait Bus {
    fn cfg_read32(&mut self, offset: u16) -> u32;
    fn cfg_write32(&mut self, offset: u16, value: u32);
    fn bar0_read32(&mut self, offset: u32) -> u32;
    fn bar0_write32(&mut self, offset: u32, value: u32);
    fn bar0_read8(&mut self, offset: u32) -> u8;
    fn bar2_read32(&mut self, offset: u32) -> u32;
    fn bar2_write32(&mut self, offset: u32, value: u32);
    fn now_ns(&mut self) -> u64;
    fn sleep_us(&mut self, us: u64);
    /// Order DMA-buffer stores before a following index or doorbell store.
    fn dma_release(&mut self);
    /// Order an index load before following DMA-buffer loads.
    fn dma_acquire(&mut self);
    fn log(&mut self, args: fmt::Arguments<'_>);
    /// Announce the next step before touching the chip. An owner may pause
    /// here so a log reader records the step before it runs.
    fn step(&mut self, what: &str) {
        self.log(format_args!("bluetooth: step {what}"));
    }
}
macro_rules! log {
    ($bus:expr, $($arg:tt)*) => { $bus.log(format_args!($($arg)*)) };
}

/// One contiguous DMA region, mapped for the device at `iova`. The chip only
/// addresses the low 4 GiB (`BCM4377_DMA_MASK`).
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
    fn alloc(&mut self, bytes: usize) -> Result<usize> {
        let at = (self.next + 63) & !63;
        let end = at.checked_add(bytes).ok_or(Error::Limit)?;
        if end > self.len || self.iova + end as u64 > DMA_MASK as u64 {
            return Err(Error::Limit);
        }
        self.next = end;
        self.fill(at, bytes, 0);
        Ok(at)
    }
    fn iova(&self, off: usize) -> u64 {
        self.iova + off as u64
    }
    fn check(&self, off: usize, n: usize) {
        assert!(off.checked_add(n).is_some_and(|e| e <= self.len), "DMA access out of range");
    }
    fn fill(&self, off: usize, n: usize, v: u8) {
        self.check(off, n);
        for i in 0..n {
            unsafe { ((self.va + off + i) as *mut u8).write_volatile(v) }
        }
    }
    fn put(&self, off: usize, data: &[u8]) {
        self.check(off, data.len());
        for (i, b) in data.iter().enumerate() {
            unsafe { ((self.va + off + i) as *mut u8).write_volatile(*b) }
        }
    }
    fn get(&self, off: usize, n: usize) -> Vec<u8> {
        self.check(off, n);
        (0..n).map(|i| unsafe { ((self.va + off + i) as *const u8).read_volatile() }).collect()
    }
    fn w16(&self, off: usize, v: u16) {
        self.put(off, &v.to_le_bytes());
    }
    fn r16(&self, off: usize) -> u16 {
        u16::from_le_bytes(self.get(off, 2).try_into().unwrap())
    }
}

pub const DMA_MASK: u32 = 0xfffffe00;

// Configuration space (vendor-specific).
const CFG_BAR0_WINDOW1: u16 = 0x80;
const CFG_BAR0_WINDOW2: u16 = 0x70;
const CFG_BAR0_CORE2_WINDOW1: u16 = 0x74;
const CFG_BAR0_CORE2_WINDOW2: u16 = 0x78;
const CFG_BAR2_WINDOW: u16 = 0x84;
const CFG_SUBSYSTEM_CTRL: u16 = 0x88;
// BCM4387 values (`bcm4377_hw_variants[BCM4387]`).
const BAR0_WINDOW1: u32 = 0x18002000;
const BAR0_WINDOW2: u32 = 0x18109000;
const BAR0_CORE2_WINDOW1: u32 = 0x18011000;
const BAR0_CORE2_WINDOW2: u32 = 0x18106000;
const BAR2_WINDOW: u32 = 0x19000000;
const OTP_OFFSET: u32 = 0x413c;

const BAR0_FW_DOORBELL: u32 = 0x140;
const BAR0_RTI_CONTROL: u32 = 0x144;
const BAR0_SLEEP_CONTROL: u32 = 0x150;
const SLEEP_AWAKE: u32 = 2;
const BAR0_DOORBELL: u32 = 0x174;
const BAR0_HOST_WINDOW_LO: u32 = 0x590;
const BAR0_HOST_WINDOW_HI: u32 = 0x594;
const BAR0_HOST_WINDOW_SIZE: u32 = 0x598;
const BAR2_BOOTSTAGE: u32 = 0x200454;
const BAR2_FW_LO: u32 = 0x200478;
const BAR2_FW_HI: u32 = 0x20047c;
const BAR2_FW_SIZE: u32 = 0x200480;
const BAR2_CONTEXT_ADDR_LO: u32 = 0x20048c;
const BAR2_CONTEXT_ADDR_HI: u32 = 0x200450;
const BAR2_RTI_STATUS: u32 = 0x20045c;
const BAR2_RTI_WINDOW_LO: u32 = 0x200494;
const BAR2_RTI_WINDOW_HI: u32 = 0x200498;
const BAR2_RTI_WINDOW_SIZE: u32 = 0x20049c;

pub const N_TRANSFER_RINGS: usize = 9;
pub const N_COMPLETION_RINGS: usize = 6;
const RING_N: u16 = 128;
const CONTROL_MSG: usize = 0x34;
const ENTRY: usize = 16;
/// Largest payload stored after a ring entry: 255 four-byte words.
const MAX_INPLACE: usize = 4 * 0xff;
// HCI_MAX_FRAME_SIZE + ACL header, HCI_MAX_SCO_SIZE + header, HCI_MAX_EVENT_SIZE + header.
pub const MAX_ACL: usize = 1028 + 4;
pub const MAX_SCO: usize = 255 + 3;
pub const MAX_EVENT: usize = 260 + 2;
const FLAG_MAPPED: u8 = 1;
const FLAG_IN_FOOTER: u8 = 2;
const RING_FLAG_VIRTUAL: u16 = 1 << 7;
const RING_FLAG_SYNC: u16 = 1 << 8;

const BOOT_NS: u64 = 5_000_000_000;
const STEP_NS: u64 = 1_000_000_000;
/// `HCI_INIT_TIMEOUT`.
pub const INIT_NS: u64 = 10_000_000_000;

// Transfer rings.
const X_CONTROL: usize = 0;
const X_HCI_H2D: usize = 1;
const X_HCI_D2H: usize = 2;
const X_SCO_H2D: usize = 3;
const X_SCO_D2H: usize = 4;
const X_ACL_H2D: usize = 5;
const X_ACL_D2H: usize = 6;
// Completion rings.
const C_CONTROL_ACK: usize = 0;
const C_HCI_ACL_ACK: usize = 1;
const C_HCI_ACL_EVENT: usize = 2;
const C_SCO_ACK: usize = 3;
const C_SCO_EVENT: usize = 4;
// `struct bcm4377_ring_state`.
const STATE_COMPLETION_HEAD: usize = 0;
const STATE_COMPLETION_TAIL: usize = 12;
const STATE_XFER_HEAD: usize = 24;
const STATE_XFER_TAIL: usize = 42;
const STATE_BYTES: usize = 60;

/// HCI packet kinds, numbered as the UART transport's type byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command = 1,
    Acl = 2,
    Sco = 3,
    Event = 4,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub kind: Kind,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Default)]
struct Xfer {
    doorbell: u8,
    payload: usize,
    mapped: usize,
    completion: u16,
    n: u16,
    generation: u8,
    sync: bool,
    virt: bool,
    d2h_buffers: bool,
    enabled: bool,
    ring: usize,
    payloads: usize,
    used: [u64; 4],
}
#[derive(Clone, Copy, Default)]
struct Completion {
    payload: usize,
    delay: u16,
    n: u16,
    enabled: bool,
    ring: usize,
    transfer_rings: u16,
}

/// The firmware and per-device data for start-up.
pub struct Firmware<'a> {
    /// The `.bin` for this board and module vendor.
    pub code: &'a [u8],
    /// The `.ptb` regulatory/calibration table.
    pub ptb: &'a [u8],
    /// The loader's calibration (`brcm,taurus-cal-blob`).
    pub calibration: &'a [u8],
    /// The loader's beamforming calibration (`brcm,taurus-bf-cal-blob`), used on stepping C2.
    pub bf_calibration: &'a [u8],
    /// The device address (`local-bd-address`, least significant byte first).
    pub address: Option<[u8; 6]>,
}

pub struct Device<B: Bus> {
    bus: B,
    dma: Dma,
    state: usize,
    xfer: [Xfer; 7],
    completion: [Completion; 5],
    received: VecDeque<Packet>,
    pub identity: otp::Identity,
    /// Completion entries the driver could not attribute.
    pub stray: u32,
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

impl<B: Bus> Device<B> {
    /// Boots the firmware, brings up the control ring and creates the HCI,
    /// SCO and ACL rings. The caller has reset the function, assigned its
    /// BARs and enabled memory decoding and bus mastering.
    pub fn start(mut bus: B, mut dma: Dma, firmware: &Firmware<'_>) -> Result<Self> {
        let mut xfer = [Xfer::default(); 7];
        let mut completion = [Completion::default(); 5];
        // `bcm4377_prepare_rings`. Ring ids, doorbells and their pairing are
        // fixed in the firmware.
        completion[C_CONTROL_ACK] = Completion { n: 32, transfer_rings: 1 << X_CONTROL, ..Default::default() };
        completion[C_HCI_ACL_ACK] =
            Completion { n: 2 * RING_N, transfer_rings: 1 << X_HCI_H2D | 1 << X_ACL_H2D, delay: 1000, ..Default::default() };
        completion[C_HCI_ACL_EVENT] = Completion {
            n: 2 * RING_N,
            payload: MAX_EVENT,
            transfer_rings: 1 << X_HCI_D2H | 1 << X_ACL_D2H,
            delay: 1000,
            ..Default::default()
        };
        completion[C_SCO_ACK] = Completion { n: RING_N, transfer_rings: 1 << X_SCO_H2D, ..Default::default() };
        completion[C_SCO_EVENT] =
            Completion { n: RING_N, payload: MAX_SCO, transfer_rings: 1 << X_SCO_D2H, ..Default::default() };
        let base = Xfer { n: RING_N, ..Default::default() };
        xfer[X_CONTROL] = Xfer { doorbell: 0, payload: CONTROL_MSG, completion: C_CONTROL_ACK as u16, ..base };
        xfer[X_HCI_H2D] = Xfer { doorbell: 1, payload: MAX_EVENT, completion: C_HCI_ACL_ACK as u16, ..base };
        xfer[X_HCI_D2H] = Xfer { doorbell: 2, completion: C_HCI_ACL_EVENT as u16, virt: true, ..base };
        xfer[X_SCO_H2D] = Xfer { doorbell: 6, payload: MAX_SCO, completion: C_SCO_ACK as u16, sync: true, ..base };
        xfer[X_SCO_D2H] = Xfer { doorbell: 6, completion: C_SCO_EVENT as u16, virt: true, sync: true, ..base };
        xfer[X_ACL_H2D] = Xfer { doorbell: 3, mapped: MAX_ACL, completion: C_HCI_ACL_ACK as u16, ..base };
        xfer[X_ACL_D2H] =
            Xfer { doorbell: 4, mapped: MAX_ACL, completion: C_HCI_ACL_EVENT as u16, d2h_buffers: true, ..base };
        for ring in &mut xfer {
            ring.payload = align4(ring.payload);
            ring.mapped = align4(ring.mapped);
            assert!(ring.payload <= MAX_INPLACE);
            if ring.virt {
                continue;
            }
            ring.ring = dma.alloc(ring.n as usize * (ENTRY + ring.payload))?;
            if ring.mapped != 0 {
                ring.payloads = dma.alloc(ring.n as usize * ring.mapped)?;
            }
        }
        for ring in &mut completion {
            ring.payload = align4(ring.payload);
            ring.ring = dma.alloc(ring.n as usize * (ENTRY + ring.payload))?;
        }
        // `bcm4377_init_context`.
        let context = dma.alloc(0x68)?;
        let state = dma.alloc(STATE_BYTES)?;
        let peripheral_info = dma.alloc(0x20)?;
        let mut c = [0u8; 0x68];
        let mut put = |at: usize, bytes: &[u8]| c[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, &1u16.to_le_bytes());
        put(2, &0x68u16.to_le_bytes());
        put(4, &2u32.to_le_bytes());
        put(8, &dma.iova(peripheral_info).to_le_bytes());
        put(16, &dma.iova(state + STATE_COMPLETION_HEAD).to_le_bytes());
        put(24, &dma.iova(state + STATE_XFER_TAIL).to_le_bytes());
        put(32, &dma.iova(state + STATE_COMPLETION_TAIL).to_le_bytes());
        put(40, &dma.iova(state + STATE_XFER_HEAD).to_le_bytes());
        put(48, &(N_COMPLETION_RINGS as u16).to_le_bytes());
        put(50, &(N_TRANSFER_RINGS as u16).to_le_bytes());
        put(52, &dma.iova(completion[C_CONTROL_ACK].ring).to_le_bytes());
        put(60, &dma.iova(xfer[X_CONTROL].ring).to_le_bytes());
        put(68, &xfer[X_CONTROL].n.to_le_bytes());
        put(70, &completion[C_CONTROL_ACK].n.to_le_bytes());
        put(72, &(xfer[X_CONTROL].doorbell as u16).to_le_bytes());
        put(74, &0xffffu16.to_le_bytes());
        put(81, &[(xfer[X_CONTROL].payload / 4) as u8]);
        dma.put(context, &c);

        // `bcm4377_init_cfg`.
        bus.step("vendor configuration windows");
        bus.cfg_write32(CFG_BAR0_WINDOW1, BAR0_WINDOW1);
        bus.cfg_write32(CFG_BAR0_WINDOW2, BAR0_WINDOW2);
        bus.cfg_write32(CFG_BAR0_CORE2_WINDOW1, BAR0_CORE2_WINDOW1);
        bus.cfg_write32(CFG_BAR0_CORE2_WINDOW2, BAR0_CORE2_WINDOW2);
        bus.cfg_write32(CFG_BAR2_WINDOW, BAR2_WINDOW);
        let control = bus.cfg_read32(CFG_SUBSYSTEM_CTRL);
        bus.cfg_write32(CFG_SUBSYSTEM_CTRL, (control & !(1 << 19)) | 1 << 16);
        let after = bus.cfg_read32(CFG_SUBSYSTEM_CTRL);
        log!(bus, "bluetooth: subsystem control {control:#x} -> {after:#x}");
        // Bring-up diagnostics: the function's configuration as the first BAR access finds it.
        let words: Vec<u32> = (0..0x100u16).step_by(4).map(|at| bus.cfg_read32(at)).collect();
        for (n, row) in words.chunks(8).enumerate() {
            log!(bus, "bluetooth: config {:#04x}: {row:08x?}", n * 32);
        }
        bus.step("read OTP through BAR0");
        let mut raw = [0u8; otp::SIZE];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = bus.bar0_read8(OTP_OFFSET + i as u32);
        }
        let identity = match otp::parse(&raw) {
            Some(identity) => identity,
            None => {
                log!(bus, "bluetooth: OTP has no stepping/vendor record; first bytes {:02x?}", &raw[..32]);
                return Err(Error::Otp);
            }
        };
        log!(bus, "bluetooth: OTP stepping={} vendor={}", identity.stepping, identity.vendor);

        let mut device = Self { bus, dma, state, xfer, completion, received: VecDeque::new(), identity, stray: 0 };
        device.boot(firmware.code)?;
        device.setup_rti(context)?;
        device.open()?;
        Ok(device)
    }

    pub fn bus(&mut self) -> &mut B {
        &mut self.bus
    }

    fn stage(&mut self) -> (u32, u32) {
        (self.bus.bar2_read32(BAR2_BOOTSTAGE), self.bus.bar2_read32(BAR2_RTI_STATUS))
    }

    /// `bcm4377_boot`: hand the firmware to the chip's loader by DMA address.
    fn boot(&mut self, code: &[u8]) -> Result<()> {
        // Bring-up diagnostics (results/apple-m2/bluetooth/run-7, run-8: the first read of BAR2 at
        // 0x200454 reset the machine). A read at the window's start first: if it answers, BAR2 itself
        // decodes and only the boot-stage area does not.
        self.bus.step("read BAR2 at offset 0");
        let first = self.bus.bar2_read32(0);
        log!(self.bus, "bluetooth: BAR2[0] = {first:#010x}");
        self.bus.step("read bootstage through BAR2");
        let (bootstage, rti) = self.stage();
        log!(self.bus, "bluetooth: bootstage {bootstage} RTI status {rti}");
        self.bus.step("hand the firmware to the loader");
        if bootstage != 0 {
            return Err(Error::State("bootstage before firmware", bootstage));
        }
        if rti != 0 {
            return Err(Error::State("RTI status before firmware", rti));
        }
        // Released again below: the loader has copied it once bootstage is 2.
        let mark = self.dma.next;
        let buffer = self.dma.alloc(code.len())?;
        self.dma.put(buffer, code);
        self.bus.dma_release();
        self.bus.bar0_write32(BAR0_HOST_WINDOW_LO, 0);
        self.bus.bar0_write32(BAR0_HOST_WINDOW_HI, 0);
        self.bus.bar0_write32(BAR0_HOST_WINDOW_SIZE, DMA_MASK);
        let iova = self.dma.iova(buffer);
        self.bus.bar2_write32(BAR2_FW_LO, iova as u32);
        self.bus.bar2_write32(BAR2_FW_HI, (iova >> 32) as u32);
        self.bus.bar2_write32(BAR2_FW_SIZE, code.len() as u32);
        let started = self.bus.now_ns();
        self.bus.bar0_write32(BAR0_FW_DOORBELL, 0);
        let mut last = 0;
        loop {
            let (bootstage, _) = self.stage();
            if bootstage != last {
                let elapsed = (self.bus.now_ns() - started) / 1_000_000;
                log!(self.bus, "bluetooth: bootstage {last} -> {bootstage} after {elapsed} ms");
                last = bootstage;
            }
            if bootstage == 2 {
                break;
            }
            if self.bus.now_ns() - started > BOOT_NS {
                log!(self.bus, "bluetooth: firmware did not boot; bootstage {bootstage}");
                return Err(Error::TimedOut("firmware boot"));
            }
            self.bus.sleep_us(1000);
        }
        self.dma.next = mark;
        Ok(())
    }

    fn wait_rti(&mut self, wanted: u32, what: &'static str) -> Result<()> {
        let started = self.bus.now_ns();
        loop {
            let (_, rti) = self.stage();
            if rti == wanted {
                return Ok(());
            }
            if rti > 2 {
                return Err(Error::Rti(rti));
            }
            if self.bus.now_ns() - started > STEP_NS {
                log!(self.bus, "bluetooth: {what}: RTI status {rti}");
                return Err(Error::TimedOut(what));
            }
            self.bus.sleep_us(500);
        }
    }

    /// `bcm4377_setup_rti`: publish the context; the control ring is live in state 2.
    fn setup_rti(&mut self, context: usize) -> Result<()> {
        self.bus.step("RTI state 1");
        self.bus.bar0_write32(BAR0_RTI_CONTROL, 1);
        self.wait_rti(1, "RTI state 1")?;
        self.bus.bar2_write32(BAR2_RTI_WINDOW_LO, 0);
        self.bus.bar2_write32(BAR2_RTI_WINDOW_HI, 0);
        self.bus.bar2_write32(BAR2_RTI_WINDOW_SIZE, DMA_MASK);
        let iova = self.dma.iova(context);
        self.bus.dma_release();
        self.bus.bar2_write32(BAR2_CONTEXT_ADDR_LO, iova as u32);
        self.bus.bar2_write32(BAR2_CONTEXT_ADDR_HI, (iova >> 32) as u32);
        self.bus.bar0_write32(BAR0_RTI_CONTROL, 2);
        self.wait_rti(2, "RTI state 2")?;
        self.completion[C_CONTROL_ACK].enabled = true;
        self.xfer[X_CONTROL].enabled = true;
        log!(self.bus, "bluetooth: RTI state 2; control ring ready");
        Ok(())
    }

    fn doorbell(&mut self, doorbell: u8, value: u16) {
        self.bus.dma_release();
        self.bus.bar0_write32(BAR0_DOORBELL, (value as u32) << 16 | (doorbell as u32) << 8 | 1 << 5);
    }

    /// `bcm4377_enqueue`. Returns the message id to wait on.
    fn enqueue(&mut self, ring_id: usize, data: &[u8]) -> Result<u8> {
        let ring = self.xfer[ring_id];
        if ring.virt || !ring.enabled || (data.len() > ring.payload && data.len() > ring.mapped) {
            return Err(Error::Limit);
        }
        let head = self.dma.r16(self.state + STATE_XFER_HEAD + 2 * ring_id);
        let tail = self.dma.r16(self.state + STATE_XFER_TAIL + 2 * ring_id);
        let new_head = (head + 1) % ring.n;
        if head >= ring.n || new_head == tail {
            return Err(Error::Limit);
        }
        let id = (0..ring.n as usize).find(|i| ring.used[i / 64] & 1 << (i % 64) == 0).ok_or(Error::Limit)?;
        self.xfer[ring_id].used[id / 64] |= 1 << (id % 64);
        let raw_id = (ring.generation as u16) << 8 | id as u16;
        let at = ring.ring + head as usize * (ENTRY + ring.payload);
        let mut entry = [0u8; ENTRY];
        entry[1..3].copy_from_slice(&(data.len() as u16).to_le_bytes());
        entry[12..14].copy_from_slice(&raw_id.to_le_bytes());
        if data.len() <= ring.payload {
            entry[0] = FLAG_IN_FOOTER;
            self.dma.put(at + ENTRY, data);
        } else {
            entry[0] = FLAG_MAPPED;
            let payload = ring.payloads + id * ring.mapped;
            entry[4..12].copy_from_slice(&self.dma.iova(payload).to_le_bytes());
            self.dma.put(payload, data);
        }
        self.dma.put(at, &entry);
        // The chip stops answering after a while idle; this wakes it.
        self.bus.bar0_write32(BAR0_SLEEP_CONTROL, SLEEP_AWAKE);
        self.bus.dma_release();
        self.dma.w16(self.state + STATE_XFER_HEAD + 2 * ring_id, new_head);
        if !ring.sync {
            self.doorbell(ring.doorbell, new_head);
        }
        Ok(id as u8)
    }

    /// Sends one control message and waits for its acknowledgement.
    fn control(&mut self, message: &[u8; CONTROL_MSG], what: &'static str) -> Result<()> {
        let id = self.enqueue(X_CONTROL, message)? as usize;
        let started = self.bus.now_ns();
        loop {
            self.poll()?;
            if self.xfer[X_CONTROL].used[id / 64] & 1 << (id % 64) == 0 {
                return Ok(());
            }
            if self.bus.now_ns() - started > STEP_NS {
                log!(self.bus, "bluetooth: no acknowledgement for {what}");
                return Err(Error::TimedOut(what));
            }
            self.bus.sleep_us(200);
        }
    }

    fn create_completion_ring(&mut self, id: usize) -> Result<()> {
        let ring = self.completion[id];
        self.dma.fill(ring.ring, ring.n as usize * (ENTRY + ring.payload), 0);
        let mut m = [0u8; CONTROL_MSG];
        m[0] = 2;
        m[2] = (ring.payload / 4) as u8;
        m[4..6].copy_from_slice(&(id as u16).to_le_bytes());
        m[6..8].copy_from_slice(&(id as u16).to_le_bytes());
        m[8..16].copy_from_slice(&self.dma.iova(ring.ring).to_le_bytes());
        m[16..18].copy_from_slice(&ring.n.to_le_bytes());
        m[18..22].copy_from_slice(&u32::MAX.to_le_bytes());
        m[30..32].copy_from_slice(&ring.delay.to_le_bytes());
        m[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        self.control(&m, "create completion ring")?;
        self.completion[id].enabled = true;
        Ok(())
    }

    fn create_transfer_ring(&mut self, id: usize) -> Result<()> {
        self.dma.w16(self.state + STATE_XFER_HEAD + 2 * id, 0);
        self.dma.w16(self.state + STATE_XFER_TAIL + 2 * id, 0);
        self.xfer[id].generation = self.xfer[id].generation.wrapping_add(1);
        self.xfer[id].used = [0; 4];
        let ring = self.xfer[id];
        let mut m = [0u8; CONTROL_MSG];
        m[0] = 1;
        m[2] = (ring.payload / 4) as u8;
        m[4..6].copy_from_slice(&(id as u16).to_le_bytes());
        m[6..8].copy_from_slice(&(id as u16).to_le_bytes());
        m[8..16].copy_from_slice(&if ring.virt { 0 } else { self.dma.iova(ring.ring) }.to_le_bytes());
        m[24..26].copy_from_slice(&ring.n.to_le_bytes());
        m[26..28].copy_from_slice(&ring.completion.to_le_bytes());
        m[28..30].copy_from_slice(&(ring.doorbell as u16).to_le_bytes());
        let flags = if ring.virt { RING_FLAG_VIRTUAL } else { 0 } | if ring.sync { RING_FLAG_SYNC } else { 0 };
        m[30..32].copy_from_slice(&flags.to_le_bytes());
        self.control(&m, "create transfer ring")?;
        if ring.d2h_buffers {
            for i in 0..ring.n as usize {
                let mut entry = [0u8; ENTRY];
                entry[0] = FLAG_MAPPED;
                entry[1..3].copy_from_slice(&(ring.mapped as u16).to_le_bytes());
                entry[4..12].copy_from_slice(&self.dma.iova(ring.payloads + i * ring.mapped).to_le_bytes());
                entry[12..14].copy_from_slice(&((ring.generation as u16) << 8 | i as u16).to_le_bytes());
                self.dma.put(ring.ring + i * ENTRY, &entry);
            }
        }
        // Device-to-host rings start with entries the device may complete.
        if ring.virt || ring.d2h_buffers {
            self.dma.w16(self.state + STATE_XFER_HEAD + 2 * id, 0xf);
            self.doorbell(ring.doorbell, 0xf);
        }
        self.xfer[id].enabled = true;
        Ok(())
    }

    /// `bcm4377_hci_open`.
    fn open(&mut self) -> Result<()> {
        for id in [C_HCI_ACL_ACK, C_HCI_ACL_EVENT, C_SCO_ACK, C_SCO_EVENT] {
            self.create_completion_ring(id)?;
        }
        for id in [X_HCI_H2D, X_HCI_D2H, X_SCO_H2D, X_SCO_D2H, X_ACL_H2D, X_ACL_D2H] {
            self.create_transfer_ring(id)?;
        }
        log!(self.bus, "bluetooth: HCI, SCO and ACL rings created");
        Ok(())
    }

    /// `bcm4377_handle_ack`.
    fn ack(&mut self, ring_id: usize, raw_id: u16) {
        let ring = &mut self.xfer[ring_id];
        let id = (raw_id & 0xff) as usize;
        if (raw_id >> 8) as u8 != ring.generation || id >= ring.n as usize || ring.used[id / 64] & 1 << (id % 64) == 0 {
            self.stray += 1;
            return;
        }
        ring.used[id / 64] &= !(1 << (id % 64));
    }

    /// `bcm4377_handle_event`: take the packet, then give the device its entry back.
    fn event(&mut self, ring_id: usize, raw_id: u16, flags: u8, kind: Kind, inline: usize, len: usize) {
        let ring = self.xfer[ring_id];
        if !ring.enabled {
            self.stray += 1;
            return;
        }
        let mut source = Some((inline, self.completion[ring.completion as usize].payload));
        if ring.d2h_buffers && flags & FLAG_MAPPED != 0 {
            let id = (raw_id & 0xff) as usize;
            source = ((raw_id >> 8) as u8 == ring.generation && id < ring.n as usize)
                .then_some((ring.payloads + id * ring.mapped, ring.mapped));
        }
        match source {
            Some((at, limit)) if len <= limit => self.received.push_back(Packet { kind, data: self.dma.get(at, len) }),
            _ => self.stray += 1,
        }
        let at = self.state + STATE_XFER_HEAD + 2 * ring_id;
        let head = (self.dma.r16(at) + 1) % ring.n;
        self.dma.w16(at, head);
        self.doorbell(ring.doorbell, head);
    }

    fn poll_ring(&mut self, id: usize) {
        let ring = self.completion[id];
        if !ring.enabled {
            return;
        }
        let tail_at = self.state + STATE_COMPLETION_TAIL + 2 * id;
        let mut tail = self.dma.r16(tail_at);
        // A bounded pass: a head that never matches cannot hold the caller.
        for _ in 0..ring.n {
            let head = self.dma.r16(self.state + STATE_COMPLETION_HEAD + 2 * id);
            if tail == head || tail >= ring.n {
                break;
            }
            self.bus.dma_acquire();
            let at = ring.ring + tail as usize * (ENTRY + ring.payload);
            let entry = self.dma.get(at, ENTRY);
            let transfer = u16::from_le_bytes([entry[2], entry[3]]) as usize;
            let raw_id = u16::from_le_bytes([entry[4], entry[5]]);
            let len = u32::from_le_bytes(entry[6..10].try_into().unwrap()) as usize;
            if transfer >= 16 || ring.transfer_rings & 1 << transfer == 0 {
                self.stray += 1;
            } else {
                match transfer {
                    X_CONTROL | X_HCI_H2D | X_SCO_H2D | X_ACL_H2D => self.ack(transfer, raw_id),
                    X_HCI_D2H => self.event(transfer, raw_id, entry[0], Kind::Event, at + ENTRY, len),
                    X_SCO_D2H => self.event(transfer, raw_id, entry[0], Kind::Sco, at + ENTRY, len),
                    X_ACL_D2H => self.event(transfer, raw_id, entry[0], Kind::Acl, at + ENTRY, len),
                    _ => self.stray += 1,
                }
            }
            tail = (tail + 1) % ring.n;
            self.dma.w16(tail_at, tail);
        }
    }

    /// Processes completions (`bcm4377_irq`); received packets queue for [`Device::recv`].
    pub fn poll(&mut self) -> Result<()> {
        // Shared memory only: a BAR read of a sleeping chip is an external abort here.
        for id in [C_CONTROL_ACK, C_HCI_ACL_EVENT, C_HCI_ACL_ACK, C_SCO_ACK, C_SCO_EVENT] {
            self.poll_ring(id);
        }
        Ok(())
    }

    pub fn recv(&mut self) -> Option<Packet> {
        self.received.pop_front()
    }

    /// Queues one HCI packet for the controller (`bcm4377_hci_send_frame`).
    pub fn send(&mut self, kind: Kind, data: &[u8]) -> Result<()> {
        let ring = match kind {
            Kind::Command => X_HCI_H2D,
            Kind::Acl => X_ACL_H2D,
            Kind::Sco => X_SCO_H2D,
            Kind::Event => return Err(Error::Malformed),
        };
        self.enqueue(ring, data).map(|_| ())
    }

    /// Sends a command and returns its Command Complete return parameters
    /// (starting with the status byte). Other packets stay queued in order.
    pub fn command(&mut self, opcode: u16, parameters: &[u8], timeout_ns: u64) -> Result<Vec<u8>> {
        let mut packet = Vec::with_capacity(3 + parameters.len());
        packet.extend_from_slice(&opcode.to_le_bytes());
        packet.push(u8::try_from(parameters.len()).map_err(|_| Error::Limit)?);
        packet.extend_from_slice(parameters);
        self.send(Kind::Command, &packet)?;
        let started = self.bus.now_ns();
        loop {
            self.poll()?;
            let answer = self.received.iter().position(|p| {
                p.kind == Kind::Event
                    && match p.data.as_slice() {
                        [0x0e, _, _, lo, hi, ..] => u16::from_le_bytes([*lo, *hi]) == opcode,
                        [0x0f, _, _, _, lo, hi, ..] => u16::from_le_bytes([*lo, *hi]) == opcode,
                        _ => false,
                    }
            });
            if let Some(at) = answer {
                let event = self.received.remove(at).unwrap().data;
                let returned = if event[0] == 0x0e { event[5..].to_vec() } else { alloc::vec![event[2]] };
                return match returned.first() {
                    Some(0) => Ok(returned),
                    Some(&status) => Err(Error::Hci(opcode, status)),
                    None => Err(Error::Malformed),
                };
            }
            if self.bus.now_ns() - started > timeout_ns {
                return Err(Error::TimedOut("HCI command"));
            }
            self.bus.sleep_us(500);
        }
    }

    /// `bcm4377_hci_setup`: calibration, the PTB table and the device address.
    /// Run before the host's HCI_Reset.
    pub fn setup(&mut self, firmware: &Firmware<'_>) -> Result<()> {
        // `bcm4387_send_calibration`: stepping C2 takes the beamforming blob.
        let calibration = if self.identity.stepping == "c2" { firmware.bf_calibration } else { firmware.calibration };
        if calibration.is_empty() {
            log!(self.bus, "bluetooth: no calibration data for stepping {}", self.identity.stepping);
            return Err(Error::Malformed);
        }
        let chunks = calibration.chunks(0xe6);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate() {
            let mut p = [0u8; 3 + 0xe6];
            p[0] = 3;
            p[1..3].copy_from_slice(&((count - i - 1) as u16).to_le_bytes());
            p[3..3 + chunk.len()].copy_from_slice(chunk);
            self.command(0xfd97, &p, INIT_NS)?;
        }
        log!(self.bus, "bluetooth: calibration sent, {} bytes in {count} blocks", calibration.len());
        // `bcm4378_send_ptb`.
        let chunks = firmware.ptb.chunks(0xcf);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate() {
            let mut p = [0u8; 2 + 0xcf];
            p[..2].copy_from_slice(&((count - i - 1) as u16).to_le_bytes());
            p[2..2 + chunk.len()].copy_from_slice(chunk);
            self.command(0xfe0d, &p, INIT_NS)?;
        }
        log!(self.bus, "bluetooth: PTB sent, {} bytes in {count} blocks", firmware.ptb.len());
        // `bcm4377_check_bdaddr`: 93:76:00:xx:87:43 is the chip's placeholder.
        let r = self.command(0x1009, &[], INIT_NS)?;
        let current: [u8; 6] = r.get(1..7).and_then(|a| a.try_into().ok()).ok_or(Error::Malformed)?;
        let placeholder = current[0] == 0x93 && current[1] == 0x76 && current[2] == 0 && current[4] == 0x87 && current[5] == 0x43;
        match firmware.address {
            Some(address) if placeholder => {
                self.command(0xfc01, &address, INIT_NS)?;
                log!(self.bus, "bluetooth: device address set from the loader's");
            }
            _ => log!(self.bus, "bluetooth: device address kept (placeholder={placeholder}, loader address={})", firmware.address.is_some()),
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
