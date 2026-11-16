//! One NVM namespace on one controller: bring-up, one I/O queue with one command at a time, and stopping.
//!
//! Every wait has a deadline and watches CSTS. A controller that fails or stops answering is disabled at once and stays
//! faulted, so no retry can race a command it may still own. Only `quiesce` decides that DMA has stopped: CC.EN clear,
//! CSTS.RDY read back clear from a live function, and bus mastering read back off.
use dross_abi::io::{device_fence, dma_acquire, dma_release};

/// Mass storage, non-volatile memory, NVMe I/O.
pub const CLASS: u32 = 0x01_08_02;
pub const PAGE: usize = 4096;
/// Queues, identify data and the PRP list, in that order: see the `*_PAGE` constants.
pub const CONTROL_BYTES: usize = 6 * PAGE;
const ADMIN_SQ_PAGE: usize = 0;
const ADMIN_CQ_PAGE: usize = 1;
const IO_SQ_PAGE: usize = 2;
const IO_CQ_PAGE: usize = 3;
const DATA_PAGE: usize = 4;
const PRP_PAGE: usize = 5;
const QUEUE_ENTRIES: u32 = 16;

/// Apple ANS2 (M1-M3 internal storage) adds two NVMMU TCB arrays, 64 entries of 128 bytes, after the common pages.
/// See m1n1 cf37927d src/nvme.c and Linux drivers/nvme/host/apple.c.
pub const APPLE_CONTROL_BYTES: usize = 10 * PAGE;
const ADMIN_TCB_PAGE: usize = 6;
const IO_TCB_PAGE: usize = 8;
const APPLE_QUEUE_ENTRIES: u32 = 64;
const TCB_BYTES: usize = 128;
const APPLE_MAX_PEND_CMDS: usize = 0x1210;
const APPLE_BOOT_STATUS: usize = 0x1300;
const APPLE_BOOT_STATUS_OK: u32 = 0xde71_ce55;
const APPLE_LINEAR_SQ_CTRL: usize = 0x24908;
const APPLE_DB_LINEAR_ASQ: usize = 0x2490c;
const APPLE_DB_LINEAR_IOSQ: usize = 0x24910;
const NVMMU_NUM: usize = 0x28100;
const NVMMU_ASQ_BASE: usize = 0x28108;
const NVMMU_IOSQ_BASE: usize = 0x28110;
const NVMMU_TCB_INVAL: usize = 0x28118;
const NVMMU_TCB_STAT: usize = 0x29120;
pub const APPLE_REGISTER_BYTES: usize = 0x40000;
const TCB_FROM_DEVICE: u8 = 1;
const TCB_TO_DEVICE: u8 = 2;

const CAP: usize = 0;
const CC: usize = 0x14;
const CSTS: usize = 0x1c;
const AQA: usize = 0x24;
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;
const DOORBELLS: usize = 0x1000;
const CC_ENABLE: u32 = 1;
const CC_SHUTDOWN_NORMAL: u32 = 1 << 14;
const CC_SHUTDOWN_MASK: u32 = 3 << 14;
const CC_QUEUE_SIZES: u32 = 6 << 16 | 4 << 20;
const CSTS_READY: u32 = 1;
const CSTS_FATAL: u32 = 2;
const CSTS_SHUTDOWN_MASK: u32 = 3 << 2;
const CSTS_SHUTDOWN_DONE: u32 = 2 << 2;

const ADMIN_DELETE_SQ: u32 = 0;
const ADMIN_CREATE_SQ: u32 = 1;
const ADMIN_DELETE_CQ: u32 = 4;
const ADMIN_CREATE_CQ: u32 = 5;
const ADMIN_IDENTIFY: u32 = 6;
const ADMIN_SET_FEATURES: u32 = 9;
const FEATURE_QUEUES: u32 = 7;
const IO_FLUSH: u32 = 0;
const IO_WRITE: u32 = 1;
const IO_READ: u32 = 2;

const ADMIN_MS: u64 = 10_000;
pub const IO_MS: u64 = 30_000;
/// What a shutdown may take when the controller doesn't say (RTD3E) or says something absurd.
const SHUTDOWN_DEFAULT_MS: u64 = 10_000;
const SHUTDOWN_MOST_MS: u64 = 60_000;

/// What the controller needs from the system.
pub trait Hw {
    fn read32(&self, offset: usize) -> u32;
    fn write32(&self, offset: usize, value: u32);
    /// Mapped bytes of the register BAR.
    fn bar_bytes(&self) -> usize;
    fn now_ms(&self) -> u64;
    /// Returns before `until_ms`, on a completion if interrupts come, soon anyway. `waited_ms` so far on this wait.
    fn pause(&mut self, waited_ms: u64, until_ms: u64);
    /// Whether an interrupt follows completions, so the queues ask for one.
    fn interrupts(&self) -> bool;
    /// Turns bus mastering off; true if read back off from a function that still answers.
    fn stop_bus_master(&mut self) -> bool;
}

/// Coherent memory the controller can reach, contiguous at both addresses.
#[derive(Clone, Copy)]
pub struct Memory {
    pub cpu: *mut u8,
    pub bus: u64,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Registers read all ones: the function no longer answers.
    Gone,
    /// CSTS.CFS, with the CSTS value.
    Fatal(u32),
    Timeout,
    /// The command's status field: type in bits 8..11, code in bits 0..8. The controller stays up.
    Status(u16),
    /// The controller or namespace is outside what this driver supports.
    Unsupported(&'static str),
    /// A completion for no command this driver sent.
    Protocol,
    /// Faulted earlier, or stopped.
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stopped {
    /// A normal shutdown finished, so the controller has committed what it held.
    pub clean: bool,
    /// Nothing can reach DMA memory any more: only then may it be reclaimed.
    pub quiescent: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Identity {
    pub vendor: u16,
    pub serial: [u8; 20],
    pub model: [u8; 40],
    pub firmware: [u8; 8],
    pub namespace: u32,
    pub block_bytes: u32,
    pub blocks: u64,
    pub volatile_cache: bool,
    pub write_protected: bool,
    pub most_blocks: u32,
    pub version: u32,
}

impl Identity {
    const EMPTY: Identity = Identity {
        vendor: 0,
        serial: [0; 20],
        model: [0; 40],
        firmware: [0; 8],
        namespace: 0,
        block_bytes: 0,
        blocks: 0,
        volatile_cache: false,
        write_protected: false,
        most_blocks: 0,
        version: 0,
    };
}

#[derive(Clone, Copy)]
struct Queue {
    id: u16,
    sq: usize,
    cq: usize,
    entries: u32,
    tail: u32,
    head: u32,
    phase: u32,
}

/// The layout `Controller::hand_over` writes, so a run never reads another build's as its own.
const HANDOVER_VERSION: u64 = 1;
/// How many words `hand_over` gives: 22 of state and the identity's 68 bytes of text in 9.
pub const HANDOVER_WORDS: usize = 31;

pub struct Controller<H: Hw> {
    pub hw: H,
    control: Memory,
    window: Memory,
    admin: Queue,
    io: Queue,
    stride: usize,
    ready_ms: u64,
    shutdown_ms: u64,
    /// The last shutdown's duration and whether it finished within `shutdown_ms`.
    pub shutdown_took_ms: Option<(u64, bool)>,
    next_id: u16,
    pub identity: Identity,
    running: bool,
    faulted: bool,
    stopped: Option<Stopped>,
    apple: bool,
    /// NVMMU invalidations that reported failure. Linux and m1n1 only warn about these.
    pub tcb_failures: u32,
}

impl<H: Hw> Controller<H> {
    /// An Apple ANS2 controller whose coprocessor firmware is already running.
    ///
    /// # Safety
    /// As for `new`, with `control` holding `APPLE_CONTROL_BYTES`.
    pub unsafe fn new_apple(hw: H, control: Memory, window: Memory) -> Self {
        assert!(control.bytes >= APPLE_CONTROL_BYTES);
        // SAFETY: the caller's guarantees cover these pages too.
        let mut controller = unsafe { Self::new(hw, control, window) };
        controller.apple = true;
        controller
    }

    /// # Safety
    /// `control` holds `CONTROL_BYTES` and `window` at least a page; both stay mapped, and at those bus addresses, until
    /// `quiesce` has reported them quiescent. Nothing else writes `control`. `hw` owns the function.
    pub unsafe fn new(hw: H, control: Memory, window: Memory) -> Self {
        assert!(control.bytes >= CONTROL_BYTES && window.bytes >= PAGE && window.bytes <= 512 * PAGE && window.bytes.is_multiple_of(PAGE));
        let queue = |id, sq, cq| Queue { id, sq: sq * PAGE, cq: cq * PAGE, entries: QUEUE_ENTRIES, tail: 0, head: 0, phase: 1 };
        Self {
            hw,
            control,
            window,
            admin: queue(0, ADMIN_SQ_PAGE, ADMIN_CQ_PAGE),
            io: queue(1, IO_SQ_PAGE, IO_CQ_PAGE),
            stride: 4,
            ready_ms: 30_000,
            shutdown_ms: SHUTDOWN_DEFAULT_MS,
            shutdown_took_ms: None,
            next_id: 0,
            identity: Identity::EMPTY,
            running: false,
            faulted: false,
            stopped: None,
            apple: false,
            tcb_failures: 0,
        }
    }

    /// A running controller's state, for a restarted driver to go on with it where this one stopped
    /// (DRIVER-RESTART.md): queue positions, timing and identity. None unless running, unfaulted and between commands
    /// (every command here completes before the next is sent). The control and window memory go separately.
    pub fn hand_over(&self) -> Option<[u64; HANDOVER_WORDS]> {
        if !self.running || self.faulted || self.stopped.is_some() {
            return None;
        }
        let id = &self.identity;
        let mut text = [0u8; 72];
        text[..20].copy_from_slice(&id.serial);
        text[20..60].copy_from_slice(&id.model);
        text[60..68].copy_from_slice(&id.firmware);
        let q = |q: &Queue| [q.entries as u64, q.tail as u64, q.head as u64, q.phase as u64];
        let (a, o) = (q(&self.admin), q(&self.io));
        let mut words = [0u64; HANDOVER_WORDS];
        let head = [HANDOVER_VERSION, self.apple as u64, a[0], a[1], a[2], a[3], o[0], o[1], o[2], o[3],
                    self.stride as u64, self.ready_ms, self.shutdown_ms, self.next_id as u64,
                    id.vendor as u64, id.namespace as u64, id.block_bytes as u64, id.blocks, id.volatile_cache as u64,
                    id.write_protected as u64, id.most_blocks as u64, id.version as u64];
        words[..head.len()].copy_from_slice(&head);
        for (word, chunk) in words[head.len()..].iter_mut().zip(text.chunks(8)) {
            *word = u64::from_le_bytes(chunk.try_into().unwrap());
        }
        Some(words)
    }

    /// The controller an earlier run handed over (`hand_over`), still running: nothing is written to it. None if the
    /// words are not ones this build wrote, or not for this kind of controller.
    ///
    /// # Safety
    /// As for `new_apple`/`new`, and `control` and `window` are the very memory, at the same bus addresses, the
    /// earlier run's controller used.
    pub unsafe fn resume(hw: H, control: Memory, window: Memory, apple: bool, words: &[u64]) -> Option<Self> {
        // SAFETY: the caller's guarantees.
        let mut c = unsafe { if apple { Self::new_apple(hw, control, window) } else { Self::new(hw, control, window) } };
        let mut w = words.iter().copied();
        let mut next = || w.next();
        if next()? != HANDOVER_VERSION || (next()? != 0) != apple {
            return None;
        }
        let queue = |q: &mut Queue, next: &mut dyn FnMut() -> Option<u64>| -> Option<()> {
            q.entries = u32::try_from(next()?).ok()?;
            q.tail = u32::try_from(next()?).ok()?;
            q.head = u32::try_from(next()?).ok()?;
            q.phase = u32::try_from(next()?).ok()?;
            (q.entries >= 2 && q.tail < q.entries && q.head < q.entries && q.phase <= 1).then_some(())
        };
        queue(&mut c.admin, &mut next)?;
        queue(&mut c.io, &mut next)?;
        c.stride = usize::try_from(next()?).ok()?;
        c.ready_ms = next()?;
        c.shutdown_ms = next()?;
        c.next_id = u16::try_from(next()?).ok()?;
        let id = &mut c.identity;
        id.vendor = u16::try_from(next()?).ok()?;
        id.namespace = u32::try_from(next()?).ok()?;
        id.block_bytes = u32::try_from(next()?).ok()?;
        id.blocks = next()?;
        id.volatile_cache = next()? != 0;
        id.write_protected = next()? != 0;
        id.most_blocks = u32::try_from(next()?).ok()?;
        id.version = u32::try_from(next()?).ok()?;
        let mut text = [0u8; 72];
        for chunk in text.chunks_mut(8) {
            chunk.copy_from_slice(&next()?.to_le_bytes());
        }
        id.serial.copy_from_slice(&text[..20]);
        id.model.copy_from_slice(&text[20..60]);
        id.firmware.copy_from_slice(&text[60..68]);
        if next().is_some() || id.block_bytes == 0 || id.blocks == 0 {
            return None;
        }
        c.running = true;
        Some(c)
    }

    pub fn start(&mut self) -> Result<(), Error> {
        let capabilities = self.read64(CAP);
        if capabilities == u64::MAX {
            return Err(Error::Gone);
        }
        // CAP.MQES counts from zero, and a queue must have at least two entries.
        let most = (capabilities & 0xffff) as u32 + 1;
        if most < 2 {
            return Err(Error::Unsupported("queue size"));
        }
        let entries = if self.apple { APPLE_QUEUE_ENTRIES } else { QUEUE_ENTRIES }.min(most);
        self.admin.entries = entries;
        self.io.entries = entries;
        self.ready_ms = (capabilities >> 24 & 0xff).max(1) * 500;
        self.stride = 4 << (capabilities >> 32 & 0xf);
        if capabilities >> 37 & 1 == 0 {
            return Err(Error::Unsupported("NVM command set"));
        }
        if capabilities >> 48 & 0xf != 0 {
            return Err(Error::Unsupported("4 KiB pages"));
        }
        if self.doorbell_offset(1, true) + 4 > self.hw.bar_bytes() {
            return Err(Error::Unsupported("register BAR size"));
        }
        self.identity.version = self.hw.read32(8);
        if self.apple {
            if self.hw.bar_bytes() < APPLE_REGISTER_BYTES || self.stride != 4 {
                return Err(Error::Unsupported("ANS2 registers"));
            }
            if self.hw.read32(APPLE_BOOT_STATUS) != APPLE_BOOT_STATUS_OK {
                return Err(Error::Unsupported("ANS2 firmware not booted"));
            }
            // Linear submission: a command's slot is its tag, and the NVMMU reads its TCB from the same slot.
            self.hw.write32(APPLE_LINEAR_SQ_CTRL, self.hw.read32(APPLE_LINEAR_SQ_CTRL) | 1);
            self.hw.write32(APPLE_MAX_PEND_CMDS, (entries - 1) << 16 | (entries - 1));
            self.hw.write32(NVMMU_NUM, entries - 1);
            self.write64(NVMMU_ASQ_BASE, self.control.bus + (ADMIN_TCB_PAGE * PAGE) as u64);
            self.write64(NVMMU_IOSQ_BASE, self.control.bus + (IO_TCB_PAGE * PAGE) as u64);
        }
        self.disable()?;
        self.hw.write32(AQA, (entries - 1) << 16 | (entries - 1));
        self.write64(ASQ, self.control.bus + (ADMIN_SQ_PAGE * PAGE) as u64);
        self.write64(ACQ, self.control.bus + (ADMIN_CQ_PAGE * PAGE) as u64);
        self.hw.write32(CC, CC_QUEUE_SIZES | CC_ENABLE);
        self.wait_state(CSTS_READY, CSTS_READY, self.ready_ms)?;
        self.running = true;
        self.identify()?;
        self.fill_prp_list();
        // One submission queue and one completion queue, both counted from zero. ANS2 has exactly one I/O pair.
        if !self.apple {
            self.admin_command(ADMIN_SET_FEATURES, 0, 0, [FEATURE_QUEUES, 0])?;
        }
        let interrupt = if self.hw.interrupts() { 2 } else { 0 };
        let sizes = (self.io.entries - 1) << 16 | self.io.id as u32;
        self.admin_command(ADMIN_CREATE_CQ, 0, self.control.bus + (IO_CQ_PAGE * PAGE) as u64, [sizes, interrupt | 1])?;
        self.admin_command(ADMIN_CREATE_SQ, 0, self.control.bus + (IO_SQ_PAGE * PAGE) as u64, [sizes, (self.io.id as u32) << 16 | 1])?;
        Ok(())
    }

    fn identify(&mut self) -> Result<(), Error> {
        self.admin_command(ADMIN_IDENTIFY, 0, self.data_bus(), [1, 0])?;
        let mut id = Identity { vendor: self.data16(0), version: self.identity.version, ..Identity::EMPTY };
        for (at, byte) in id.serial.iter_mut().enumerate() {
            *byte = self.data8(4 + at);
        }
        for (at, byte) in id.model.iter_mut().enumerate() {
            *byte = self.data8(24 + at);
        }
        for (at, byte) in id.firmware.iter_mut().enumerate() {
            *byte = self.data8(64 + at);
        }
        // Log2 of pages (CAP.MPSMIN is 4 KiB here), and zero when there is no limit.
        let mdts = self.data8(77) as usize;
        let transfer = if mdts == 0 || mdts >= 16 { self.window.bytes } else { self.window.bytes.min(PAGE << mdts) };
        let rtd3e = self.data32(88) as u64;
        if rtd3e != 0 {
            // RTD3E is the drive's typical worst; after a long burst of writes the 600p took longer than its own
            // (results/five-phase3-20261115/board/install: not done in time). Never less than the default.
            self.shutdown_ms = rtd3e.div_ceil(1000).clamp(SHUTDOWN_DEFAULT_MS, SHUTDOWN_MOST_MS);
        }
        if self.data8(512) & 0xf > 6 || self.data8(513) & 0xf > 4 {
            return Err(Error::Unsupported("queue entry sizes"));
        }
        id.volatile_cache = self.data8(525) & 1 != 0;
        // ANS2 rejects the active namespace list (CNS 2) with Invalid Namespace or Format, as Linux's
        // NVME_QUIRK_IDENTIFY_CNS records; its one namespace is 1.
        id.namespace = if self.apple {
            1
        } else {
            self.admin_command(ADMIN_IDENTIFY, 0, self.data_bus(), [2, 0])?;
            self.data32(0)
        };
        if id.namespace == 0 {
            return Err(Error::Unsupported("no active namespace"));
        }
        self.admin_command(ADMIN_IDENTIFY, id.namespace, self.data_bus(), [0, 0])?;
        id.blocks = self.data32(0) as u64 | (self.data32(4) as u64) << 32;
        let format = self.data8(26) as usize & 0xf;
        let layout = self.data32(128 + format * 4);
        let shift = layout >> 16 & 0xff;
        if layout & 0xffff != 0 {
            return Err(Error::Unsupported("metadata in the LBA format"));
        }
        if !(9..=12).contains(&shift) || id.blocks == 0 {
            return Err(Error::Unsupported("block size"));
        }
        id.block_bytes = 1 << shift;
        id.most_blocks = (transfer >> shift) as u32;
        if id.most_blocks == 0 {
            return Err(Error::Unsupported("transfer size"));
        }
        id.write_protected = self.data8(99) & 1 != 0;
        self.identity = id;
        Ok(())
    }

    /// One entry per window page, so that a transfer starting at page k points at entry k.
    fn fill_prp_list(&mut self) {
        for page in 1..self.window.bytes / PAGE {
            let at = PRP_PAGE * PAGE + (page - 1) * 8;
            let bus = self.window.bus + (page * PAGE) as u64;
            // SAFETY: at most 511 entries of the PRP page, which only this driver writes; no command uses it yet.
            unsafe { (self.control.cpu.add(at) as *mut u64).write_volatile(bus.to_le()) };
        }
        dma_release();
    }

    /// The window's address and size, which clients map and fill.
    pub fn window(&self) -> Memory {
        self.window
    }

    pub fn can_write(&self) -> bool {
        !self.identity.write_protected
    }

    /// Bytes of window a request may name.
    pub fn window_bytes(&self) -> u64 {
        self.window.bytes as u64
    }

    pub fn read(&mut self, lba: u64, count: u32) -> Result<(), Error> {
        self.transfer(IO_READ, lba, count)
    }

    pub fn write(&mut self, lba: u64, count: u32) -> Result<(), Error> {
        self.transfer(IO_WRITE, lba, count)
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        if self.faulted || !self.running {
            return Err(Error::Stopped);
        }
        // Without a volatile cache what was written has already landed.
        if !self.identity.volatile_cache {
            return Ok(());
        }
        let mut command = [0u32; 16];
        command[0] = IO_FLUSH;
        command[1] = self.identity.namespace;
        self.submit(true, command, IO_MS).map(|_| ())
    }

    fn transfer(&mut self, opcode: u32, lba: u64, count: u32) -> Result<(), Error> {
        if self.faulted || !self.running {
            return Err(Error::Stopped);
        }
        let block = self.identity.block_bytes as usize;
        let (mut lba, mut left, mut page) = (lba, count, 0usize);
        while left > 0 {
            let blocks = left.min(self.identity.most_blocks);
            let bytes = blocks as usize * block;
            let pages = bytes.div_ceil(PAGE);
            let first = self.window.bus + (page * PAGE) as u64;
            let second = match pages {
                1 => 0,
                2 => first + PAGE as u64,
                _ => self.control.bus + (PRP_PAGE * PAGE + page * 8) as u64,
            };
            let mut command = [0u32; 16];
            command[0] = opcode;
            command[1] = self.identity.namespace;
            command[6] = first as u32;
            command[7] = (first >> 32) as u32;
            command[8] = second as u32;
            command[9] = (second >> 32) as u32;
            command[10] = lba as u32;
            command[11] = (lba >> 32) as u32;
            command[12] = blocks - 1;
            self.submit(true, command, IO_MS)?;
            lba += blocks as u64;
            left -= blocks;
            page += pages;
        }
        Ok(())
    }

    fn admin_command(&mut self, opcode: u32, namespace: u32, data: u64, words: [u32; 2]) -> Result<u32, Error> {
        let mut command = [0u32; 16];
        command[0] = opcode;
        command[1] = namespace;
        command[6] = data as u32;
        command[7] = (data >> 32) as u32;
        command[10] = words[0];
        command[11] = words[1];
        self.submit(false, command, ADMIN_MS)
    }

    /// Sends a command and waits for it; there is never another outstanding. The result is the completion's DW0.
    fn submit(&mut self, io: bool, mut command: [u32; 16], limit_ms: u64) -> Result<u32, Error> {
        let mut queue = if io { self.io } else { self.admin };
        self.next_id = self.next_id.wrapping_add(1);
        // ANS2 tags are slots below the queue depth; its completions carry the tag where the command ID goes.
        let id = if self.apple { queue.tail as u16 } else { self.next_id };
        command[0] |= (id as u32) << 16;
        if self.apple {
            self.write_tcb(io, id as usize, &command);
        }
        let entry = queue.sq + queue.tail as usize * 64;
        for (index, word) in command.iter().enumerate() {
            // SAFETY: inside the queue's page, and the tail's entry belongs to the driver until the doorbell below.
            unsafe { (self.control.cpu.add(entry + index * 4) as *mut u32).write_volatile(word.to_le()) };
        }
        queue.tail = (queue.tail + 1) % queue.entries;
        dma_release();
        device_fence();
        if self.apple {
            self.hw.write32(if io { APPLE_DB_LINEAR_IOSQ } else { APPLE_DB_LINEAR_ASQ }, id as u32);
        } else {
            self.hw.write32(self.doorbell_offset(queue.id, false), queue.tail);
        }
        let result = self.complete(&mut queue, id, limit_ms);
        if io {
            self.io = queue;
        } else {
            self.admin = queue;
        }
        result
    }

    fn complete(&mut self, queue: &mut Queue, id: u16, limit_ms: u64) -> Result<u32, Error> {
        let started = self.hw.now_ms();
        let until = started + limit_ms;
        let entry = queue.cq + queue.head as usize * 16;
        let cpu = self.control.cpu;
        // SAFETY: inside the queue's page; the controller writes the entry, so it is only read volatile.
        let word = |at: usize| u32::from_le(unsafe { (cpu.add(entry + at) as *const u32).read_volatile() });
        loop {
            let status = word(12);
            if status >> 16 & 1 == queue.phase {
                dma_acquire();
                let (result, position) = (word(0), word(8));
                let status = word(12);
                queue.head = (queue.head + 1) % queue.entries;
                if queue.head == 0 {
                    queue.phase ^= 1;
                }
                if self.apple {
                    // The slot's TCB must be invalidated before the tag is reused.
                    self.hw.write32(NVMMU_TCB_INVAL, status & 0xffff);
                    if self.hw.read32(NVMMU_TCB_STAT) != 0 {
                        self.tcb_failures += 1;
                    }
                }
                self.hw.write32(self.doorbell_offset(queue.id, true), queue.head);
                // ANS2 leaves the SQ head and ID reserved.
                if status & 0xffff != id as u32 || (!self.apple && position >> 16 != queue.id as u32) {
                    return Err(self.fault(Error::Protocol));
                }
                // Code in bits 0..8 and type in 8..11 of this field; the rest describes retrying.
                let field = (status >> 17 & 0x7ff) as u16;
                return if field == 0 { Ok(result) } else { Err(Error::Status(field)) };
            }
            let state = self.hw.read32(CSTS);
            if state == u32::MAX {
                return Err(self.fault(Error::Gone));
            }
            if state & CSTS_FATAL != 0 {
                return Err(self.fault(Error::Fatal(state)));
            }
            let now = self.hw.now_ms();
            if now >= until {
                return Err(self.fault(Error::Timeout));
            }
            self.hw.pause(now - started, until);
        }
    }

    /// For the idle loop: a controller that fails with nothing outstanding is stopped as well.
    pub fn check(&mut self) -> Result<(), Error> {
        if self.faulted {
            return Err(Error::Stopped);
        }
        let state = self.hw.read32(CSTS);
        if state == u32::MAX {
            return Err(self.fault(Error::Gone));
        }
        if state & CSTS_FATAL != 0 {
            return Err(self.fault(Error::Fatal(state)));
        }
        Ok(())
    }

    fn fault(&mut self, error: Error) -> Error {
        self.faulted = true;
        self.quiesce();
        error
    }

    /// Normal shutdown if the controller is healthy, then `quiesce`.
    pub fn stop(&mut self) -> Stopped {
        if let Some(stopped) = self.stopped {
            return stopped;
        }
        let mut clean = false;
        if self.running && !self.faulted && self.check().is_ok() {
            let queues = self.admin_command(ADMIN_DELETE_SQ, 0, 0, [self.io.id as u32, 0]).and_then(|_| self.admin_command(ADMIN_DELETE_CQ, 0, 0, [self.io.id as u32, 0]));
            if queues.is_ok() {
                let control = self.hw.read32(CC);
                let started = self.hw.now_ms();
                self.hw.write32(CC, control & !CC_SHUTDOWN_MASK | CC_SHUTDOWN_NORMAL);
                clean = self.wait_state(CSTS_SHUTDOWN_MASK, CSTS_SHUTDOWN_DONE, self.shutdown_ms).is_ok();
                self.shutdown_took_ms = Some((self.hw.now_ms().saturating_sub(started), clean));
            }
        }
        let mut stopped = self.quiesce();
        stopped.clean = clean;
        self.stopped = Some(stopped);
        stopped
    }

    /// Disables the controller and bus mastering, reading both back. Safe at any point after `new`, more than once.
    pub fn quiesce(&mut self) -> Stopped {
        self.running = false;
        if let Some(stopped) = self.stopped {
            return stopped;
        }
        let disabled = self.disable().is_ok();
        let master_off = self.hw.stop_bus_master();
        let stopped = Stopped { clean: false, quiescent: disabled && master_off };
        // One that couldn't be proven may yet be retried at teardown.
        if stopped.quiescent {
            self.stopped = Some(stopped);
        }
        stopped
    }

    fn disable(&mut self) -> Result<(), Error> {
        let control = self.hw.read32(CC);
        if control == u32::MAX {
            return Err(Error::Gone);
        }
        // CC.EN may only fall once CSTS.RDY has risen; a fatal controller never raises it, and is reset anyway.
        if control & CC_ENABLE != 0 {
            let state = self.hw.read32(CSTS);
            if state & CSTS_FATAL == 0 && state & CSTS_READY == 0 {
                let _ = self.wait_state(CSTS_READY, CSTS_READY, self.ready_ms);
            }
            self.hw.write32(CC, control & !(CC_ENABLE | CC_SHUTDOWN_MASK));
        }
        self.wait_state(CSTS_READY, 0, self.ready_ms)
    }

    /// Until CSTS has `value` in `mask`. CFS ends the wait unless this is the wait for the controller to come down.
    fn wait_state(&mut self, mask: u32, value: u32, limit_ms: u64) -> Result<(), Error> {
        let started = self.hw.now_ms();
        let until = started + limit_ms;
        loop {
            let state = self.hw.read32(CSTS);
            if state == u32::MAX {
                return Err(Error::Gone);
            }
            if state & mask == value {
                return Ok(());
            }
            if state & CSTS_FATAL != 0 && value != 0 {
                return Err(Error::Fatal(state));
            }
            let now = self.hw.now_ms();
            if now >= until {
                return Err(Error::Timeout);
            }
            self.hw.pause(now - started, until);
        }
    }

    /// The NVMMU's copy of a command: opcode, direction, slot, length and PRPs, as Linux's apple_nvme_submit_cmd.
    fn write_tcb(&mut self, io: bool, slot: usize, command: &[u32; 16]) {
        let opcode = command[0] as u8;
        let prp1 = command[6] as u64 | (command[7] as u64) << 32;
        let mut tcb = [0u8; TCB_BYTES];
        tcb[0] = opcode;
        tcb[1] = if prp1 == 0 { 0 } else if opcode & 1 != 0 { TCB_TO_DEVICE } else { TCB_FROM_DEVICE };
        tcb[2] = slot as u8;
        tcb[4..8].copy_from_slice(&command[12].to_le_bytes());
        tcb[24..32].copy_from_slice(&prp1.to_le_bytes());
        tcb[32..36].copy_from_slice(&command[8].to_le_bytes());
        tcb[36..40].copy_from_slice(&command[9].to_le_bytes());
        let at = (if io { IO_TCB_PAGE } else { ADMIN_TCB_PAGE }) * PAGE + slot * TCB_BYTES;
        assert!(slot < APPLE_QUEUE_ENTRIES as usize);
        for (index, byte) in tcb.iter().enumerate() {
            // SAFETY: inside the queue's TCB pages, which only this driver writes, for a slot with no command in flight.
            unsafe { self.control.cpu.add(at + index).write_volatile(*byte) };
        }
    }

    fn doorbell_offset(&self, queue: u16, completion: bool) -> usize {
        DOORBELLS + (queue as usize * 2 + completion as usize) * self.stride
    }

    fn read64(&self, offset: usize) -> u64 {
        let low = self.hw.read32(offset) as u64;
        low | (self.hw.read32(offset + 4) as u64) << 32
    }

    fn write64(&self, offset: usize, value: u64) {
        self.hw.write32(offset, value as u32);
        self.hw.write32(offset + 4, (value >> 32) as u32);
    }

    fn data_bus(&self) -> u64 {
        self.control.bus + (DATA_PAGE * PAGE) as u64
    }

    fn data8(&self, at: usize) -> u8 {
        assert!(at < PAGE);
        // SAFETY: inside the data page, which the controller writes during identify commands and no other time.
        unsafe { self.control.cpu.add(DATA_PAGE * PAGE + at).read_volatile() }
    }

    fn data16(&self, at: usize) -> u16 {
        self.data8(at) as u16 | (self.data8(at + 1) as u16) << 8
    }

    fn data32(&self, at: usize) -> u32 {
        self.data16(at) as u32 | (self.data16(at + 2) as u32) << 16
    }
}

#[cfg(test)]
mod tests;
