//! The QEMU Quadra 800's built-in NCR53C9x/FAS100A ESP SCSI controller, as a polled pseudo-DMA initiator.
//!
//! QEMU's q800 machine puts the ESP register bank at 0x50010000 (register `n` at `n << 4`) and its
//! pseudo-DMA port at 0x50010100, in the same 4 KiB page the kernel grants a driver. The pseudo-DMA
//! path moves every byte through the CPU (MOVEW to/from the PDMA port), so there is no bus-mastering
//! DMA to grant and no interrupt to route: the driver polls the ESP's own status register. The kernel
//! boots this controller in disconnected mode; a SELECT command is allowed there, and once a target
//! answers the controller accepts the initiator data-transfer commands.
//!
//! The driver talks directly to SCSI target 0: TEST UNIT READY, REQUEST SENSE, INQUIRY, READ
//! CAPACITY(10), READ(10), WRITE(10) and SYNCHRONIZE CACHE(10). Transfers are split into chunks of
//! `CHUNK` bytes. A failed or timed-out transfer resets the controller and poisons the disk until this
//! service is restarted, rather than letting stale FIFO bytes reach a later write.
#![cfg_attr(not(test), no_std)]

/// The device page's size; the kernel grants exactly this range.
pub const PAGE_BYTES: usize = 4096;
/// Pseudo-DMA port offset inside the ESP page (QEMU `esp-pdma`).
pub const PDMA_OFFSET: usize = 0x100;
/// One SCSI logical block as QEMU's `scsi-hd` presents a raw file.
pub const BLOCK_SIZE: u32 = 512;
/// Largest data chunk handed to one pseudo-DMA transfer command. The ESP pseudo-DMA register count is
/// kept inside the 16-bit range the Quadra's driver uses. 16 KiB also stays below 0x8000, which the
/// current LLVM m68k backend sometimes materialises with a sign-extending `moveaw`.
pub const CHUNK: usize = 16 * 1024;
/// The block-protocol window this driver offers fsd. fsd caches in 64 KiB chunks, so its window must
/// hold at least one.
pub const WINDOW: usize = 64 * 1024;
/// Time allowed for one SCSI command, including a host flush.
const COMMAND_NS: u64 = 10_000_000_000;
const QUIESCE_NS: u64 = 1_000_000_000;

const TCLO: u8 = 0;
const TCMID: u8 = 1;
const FIFO: u8 = 2;
const CMD: u8 = 3;
const RSTAT: u8 = 4;
const WBUSID: u8 = 4;
const RINTR: u8 = 5;
const RFLAGS: u8 = 7;
const TCHI: u8 = 14;

const CMD_FLUSH: u8 = 0x01;
const CMD_RESET: u8 = 0x02;
const CMD_TI: u8 = 0x10;
const CMD_ICCS: u8 = 0x11;
const CMD_MSGACC: u8 = 0x12;
const CMD_SEL: u8 = 0x41;
const CMD_DMA: u8 = 0x80;

const STAT_DO: u8 = 0;
const STAT_DI: u8 = 1;
const STAT_ST: u8 = 3;
const STAT_INT: u8 = 0x80;
const STAT_PHASE: u8 = 7;

const INTR_BS: u8 = 0x10;
const INTR_DC: u8 = 0x20;
const INTR_IL: u8 = 0x40;
const INTR_RST: u8 = 0x80;

const FIFO_COUNT: u8 = 0x1f;
const FIFO_CAPACITY: u8 = 16;

/// The controller's error for one command, or the disk's refusal before it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    NotReady,
    Bounds,
    Timeout,
    Protocol,
    Status(u8),
    Faulted,
}

impl Error {
    /// Linux errno for the block protocol.
    pub fn errno(self) -> i64 {
        match self {
            Error::Invalid => -22,
            Error::NotReady => -19,
            Error::Bounds => -22,
            Error::Timeout => -5,
            Error::Protocol => -5,
            Error::Status(_) => -5,
            Error::Faulted => -5,
        }
    }
}

/// 68040 monotonic nanoseconds (the runtime's `sys::clock`).
pub type Clock = fn() -> u64;

/// The polled controller: register and pseudo-DMA access only.
pub struct Esp {
    regs: *mut u8,
    clock: Clock,
}

// The driver runs the controller from one thread.
unsafe impl Send for Esp {}

impl Esp {
    /// Wrap the mapped ESP device page. SAFETY: `regs` must point at a writable 4 KiB mapping of
    /// physical 0x50010000 (the kernel's `esp` grant) for this value's lifetime.
    pub unsafe fn new(regs: *mut u8, clock: Clock) -> Self {
        Self { regs, clock }
    }

    fn read(&self, reg: u8) -> u8 {
        dross_fence();
        // SAFETY: `regs` is the granted page; register `reg` is inside its first 256 bytes.
        let value = unsafe { self.regs.add(usize::from(reg) << 4).read_volatile() };
        dross_fence();
        value
    }

    fn write(&self, reg: u8, value: u8) {
        dross_fence();
        // SAFETY: as `read`.
        unsafe { self.regs.add(usize::from(reg) << 4).write_volatile(value) };
        dross_fence();
    }

    fn pdma_read(&self) -> u16 {
        dross_fence();
        // SAFETY: the PDMA port is inside the granted page, 2-byte aligned on the 68040 (0x50010100).
        let value = unsafe { (self.regs.add(PDMA_OFFSET) as *const u16).read_volatile() };
        dross_fence();
        value
    }

    fn pdma_write(&self, value: u16) {
        dross_fence();
        // SAFETY: as `pdma_read`.
        unsafe { (self.regs.add(PDMA_OFFSET) as *mut u16).write_volatile(value) };
        dross_fence();
    }

    fn deadline(&self, ns: u64) -> u64 {
        (self.clock)().saturating_add(ns)
    }

    fn expired(&self, deadline: u64) -> bool {
        (self.clock)() >= deadline
    }

    /// Software-reset the ESP and leave it disconnected, ready for a SELECT.
    pub fn reset(&mut self) {
        self.write(CMD, CMD_RESET);
        // Give QEMU's device model a few more reads to settle; no state is needed from the reset.
        for _ in 0..64 {
            let _ = self.read(RSTAT);
        }
        self.write(WBUSID, 0);
    }

    fn wait_int(&mut self, deadline: u64) -> Result<u8, Error> {
        let mut spins = 0u32;
        loop {
            if self.read(RSTAT) & STAT_INT != 0 {
                let intr = self.read(RINTR);
                return Ok(intr);
            }
            spins = spins.wrapping_add(1);
            if spins & 0xff == 0 && self.expired(deadline) {
                return Err(Error::Timeout);
            }
            core::hint::spin_loop();
        }
    }

    fn phase(&self) -> u8 {
        self.read(RSTAT) & STAT_PHASE
    }

    fn set_tc(&self, bytes: usize) {
        let n = bytes as u32;
        self.write(TCLO, n as u8);
        self.write(TCMID, (n >> 8) as u8);
        self.write(TCHI, (n >> 16) as u8);
    }

    fn check_intr(intr: u8, want: u8) -> Result<(), Error> {
        if intr & (INTR_DC | INTR_IL | INTR_RST) != 0 || intr & want == 0 {
            return Err(Error::Protocol);
        }
        Ok(())
    }

    /// Select target 0, send `cdb`, and consume the command-acceptance interrupt.
    fn select(&mut self, cdb: &[u8], deadline: u64) -> Result<(), Error> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(Error::Invalid);
        }
        self.write(CMD, CMD_FLUSH);
        for &byte in cdb {
            self.write(FIFO, byte);
        }
        self.write(CMD, CMD_SEL);
        let intr = self.wait_int(deadline)?;
        if intr & (INTR_DC | INTR_IL | INTR_RST) != 0 {
            return Err(if intr & INTR_DC != 0 { Error::NotReady } else { Error::Protocol });
        }
        Ok(())
    }

    /// Consume the status and message phases of a completed command, returning the SCSI status.
    fn finish_status(&mut self, deadline: u64) -> Result<u8, Error> {
        if self.phase() != STAT_ST {
            return Err(Error::Protocol);
        }
        self.write(CMD, CMD_ICCS);
        let intr = self.wait_int(deadline)?;
        Self::check_intr(intr, 0x08)?; // INTR_FC: function complete
        let status = self.read(FIFO);
        let _message = self.read(FIFO);
        self.write(CMD, CMD_MSGACC);
        let _ = self.read(RINTR);
        Ok(status)
    }

    /// Move `buf.len()` bytes from the controller in its DATA IN phase.
    fn transfer_in(&mut self, buf: &mut [u8], deadline: u64) -> Result<(), Error> {
        if buf.len() % 2 != 0 {
            return Err(Error::Invalid);
        }
        let mut done = 0usize;
        while done < buf.len() {
            let chunk = (buf.len() - done).min(CHUNK) & !1;
            self.set_tc(chunk);
            self.write(CMD, CMD_TI | CMD_DMA);
            let mut at = 0usize;
            while at < chunk {
                let mut spins = 0u32;
                loop {
                    if self.read(RFLAGS) & FIFO_COUNT >= 2 {
                        break;
                    }
                    spins = spins.wrapping_add(1);
                    if spins & 0xff == 0 && self.expired(deadline) {
                        return Err(Error::Timeout);
                    }
                    core::hint::spin_loop();
                }
                let word = self.pdma_read();
                let bytes = word.to_be_bytes();
                buf[done + at] = bytes[0];
                buf[done + at + 1] = bytes[1];
                at += 2;
            }
            let intr = self.wait_int(deadline)?;
            Self::check_intr(intr, INTR_BS)?;
            done += chunk;
        }
        Ok(())
    }

    /// Move `buf.len()` bytes to the controller in its DATA OUT phase.
    fn transfer_out(&mut self, buf: &[u8], deadline: u64) -> Result<(), Error> {
        if buf.len() % 2 != 0 {
            return Err(Error::Invalid);
        }
        let mut done = 0usize;
        while done < buf.len() {
            let chunk = (buf.len() - done).min(CHUNK) & !1;
            self.set_tc(chunk);
            self.write(CMD, CMD_TI | CMD_DMA);
            let mut at = 0usize;
            while at < chunk {
                let mut spins = 0u32;
                loop {
                    if self.read(RFLAGS) & FIFO_COUNT <= FIFO_CAPACITY - 2 {
                        break;
                    }
                    spins = spins.wrapping_add(1);
                    if spins & 0xff == 0 && self.expired(deadline) {
                        return Err(Error::Timeout);
                    }
                    core::hint::spin_loop();
                }
                let word = u16::from_be_bytes([buf[done + at], buf[done + at + 1]]);
                self.pdma_write(word);
                at += 2;
            }
            let intr = self.wait_int(deadline)?;
            Self::check_intr(intr, INTR_BS)?;
            done += chunk;
        }
        Ok(())
    }

    /// Run a command expected to return `buf.len()` bytes of DATA IN; returns the SCSI status.
    fn command_in(&mut self, cdb: &[u8], buf: &mut [u8]) -> Result<u8, Error> {
        let deadline = self.deadline(COMMAND_NS);
        self.select(cdb, deadline)?;
        match self.phase() {
            STAT_DI => {
                self.transfer_in(buf, deadline)?;
                self.finish_status(deadline)
            }
            STAT_ST => self.finish_status(deadline),
            _ => {
                self.reset();
                Err(Error::Protocol)
            }
        }
    }

    /// Run a command with no data phase; returns the SCSI status.
    fn command_none(&mut self, cdb: &[u8]) -> Result<u8, Error> {
        let deadline = self.deadline(COMMAND_NS);
        self.select(cdb, deadline)?;
        if self.phase() == STAT_ST {
            return self.finish_status(deadline);
        }
        // A no-data command that completes asynchronously raises its interrupt when it reaches the
        // status phase.
        let _ = self.wait_int(deadline)?;
        if self.phase() == STAT_ST {
            self.finish_status(deadline)
        } else {
            self.reset();
            Err(Error::Protocol)
        }
    }

    /// Run a data-out command. Returns the SCSI status.
    fn command_out(&mut self, cdb: &[u8], buf: &[u8]) -> Result<u8, Error> {
        let deadline = self.deadline(COMMAND_NS);
        self.select(cdb, deadline)?;
        if self.phase() != STAT_DO {
            return if self.phase() == STAT_ST { self.finish_status(deadline) } else {
                self.reset();
                Err(Error::Protocol)
            };
        }
        self.transfer_out(buf, deadline)?;
        self.finish_status(deadline)
    }

    /// REQUEST SENSE (18 bytes), used to clear a unit attention or report a failed command.
    fn request_sense(&mut self) -> Result<[u8; 18], Error> {
        let mut sense = [0u8; 18];
        let status = self.command_in(&cdb_request_sense(), &mut sense)?;
        if status != 0 {
            return Err(Error::Status(status));
        }
        Ok(sense)
    }

    fn clear_unit_attention(&mut self) -> Result<(), Error> {
        for _ in 0..3 {
            let status = self.command_none(&cdb_test_unit_ready())?;
            if status == 0 {
                return Ok(());
            }
            let _ = self.request_sense()?;
        }
        Err(Error::Protocol)
    }

    fn capacity(&mut self) -> Result<(u32, u32), Error> {
        let mut reply = [0u8; 8];
        let mut last = Error::Protocol;
        for _ in 0..3 {
            let status = self.command_in(&cdb_read_capacity(), &mut reply)?;
            if status == 0 {
                let (lba, size) = parse_capacity(&reply);
                return Ok((lba, size));
            }
            last = Error::Status(status);
            let _ = self.request_sense()?;
        }
        Err(last)
    }

    fn synchronize(&mut self) -> Result<(), Error> {
        let status = self.command_none(&cdb_sync_cache())?;
        match status {
            0 => Ok(()),
            s => {
                let _ = self.request_sense();
                Err(Error::Status(s))
            }
        }
    }
}

#[inline(always)]
fn dross_fence() {
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// A block disk on the ESP controller, checked against its real geometry.
pub struct ScsiDisk {
    esp: Esp,
    block_size: u32,
    blocks: u64,
    faulted: bool,
}

impl ScsiDisk {
    /// Take over the controller at target 0, clear its power-on unit attention, and read capacity.
    pub fn open(mut esp: Esp) -> Result<Self, Error> {
        esp.reset();
        // TEST UNIT READY and REQUEST SENSE settle the unit attention QEMU raises after reset.
        let _ = esp.clear_unit_attention();
        let (last, block_size) = esp.capacity()?;
        if block_size == 0 || !block_size.is_power_of_two() || !(512..=4096).contains(&block_size) || block_size % 2 != 0
        {
            return Err(Error::Invalid);
        }
        let blocks = u64::from(last).checked_add(1).ok_or(Error::Invalid)?;
        Ok(Self { esp, block_size, blocks, faulted: false })
    }

    pub fn block_size(&self) -> u32 {
        self.block_size
    }

    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    fn check(&mut self, lba: u64, bytes: usize) -> Result<(u32, u16), Error> {
        if self.faulted {
            return Err(Error::Faulted);
        }
        let bs = self.block_size as usize;
        if bytes == 0 || bytes % bs != 0 {
            return Err(Error::Invalid);
        }
        let count = bytes / bs;
        if count == 0 || count > 0x7fff || lba > u32::MAX as u64 {
            return Err(Error::Bounds);
        }
        let end = lba.checked_add(count as u64).ok_or(Error::Bounds)?;
        if end > self.blocks {
            return Err(Error::Bounds);
        }
        Ok((lba as u32, count as u16))
    }

    fn poison(&mut self) {
        self.esp.reset();
        self.faulted = true;
    }

    pub fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        let (lba, count) = self.check(lba, out.len())?;
        let cdb = cdb_read10(lba, count);
        let status = match self.esp.command_in(&cdb, out) {
            Ok(status) => status,
            Err(e) => {
                self.poison();
                return Err(e);
            }
        };
        if status != 0 {
            let _ = self.esp.request_sense();
            return Err(Error::Status(status));
        }
        Ok(())
    }

    pub fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        let (lba, count) = self.check(lba, data.len())?;
        let cdb = cdb_write10(lba, count);
        let status = match self.esp.command_out(&cdb, data) {
            Ok(status) => status,
            Err(e) => {
                self.poison();
                return Err(e);
            }
        };
        if status != 0 {
            let _ = self.esp.request_sense();
            return Err(Error::Status(status));
        }
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        if self.faulted {
            return Err(Error::Faulted);
        }
        match self.esp.synchronize() {
            Ok(()) => Ok(()),
            Err(e @ Error::Timeout | e @ Error::Protocol) => {
                self.poison();
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    /// Stop serving: flush what was acknowledged if the controller is healthy, then reset the ESP to
    /// disconnected mode. No request is active here (the block server answers one at a time).
    pub fn quiesce(&mut self) -> Result<(), Error> {
        let result = if self.faulted {
            Err(Error::Faulted)
        } else {
            let deadline = self.esp.deadline(QUIESCE_NS);
            self.esp.select(&cdb_sync_cache(), deadline).and_then(|()| {
                if self.esp.phase() != STAT_ST {
                    return Err(Error::Protocol);
                }
                match self.esp.finish_status(deadline)? {
                    0 => Ok(()),
                    status => Err(Error::Status(status)),
                }
            })
        };
        self.esp.reset();
        result
    }
}

pub fn cdb_test_unit_ready() -> [u8; 6] {
    [0x00, 0, 0, 0, 0, 0]
}

pub fn cdb_request_sense() -> [u8; 6] {
    [0x03, 0, 0, 0, 18, 0]
}

pub fn cdb_inquiry() -> [u8; 6] {
    [0x12, 0, 0, 0, 36, 0]
}

pub fn cdb_read_capacity() -> [u8; 10] {
    [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

pub fn cdb_read10(lba: u32, blocks: u16) -> [u8; 10] {
    let mut cdb = [0u8; 10];
    cdb[0] = 0x28;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes());
    cdb[7..9].copy_from_slice(&blocks.to_be_bytes());
    cdb
}

pub fn cdb_write10(lba: u32, blocks: u16) -> [u8; 10] {
    let mut cdb = [0u8; 10];
    cdb[0] = 0x2a;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes());
    cdb[7..9].copy_from_slice(&blocks.to_be_bytes());
    cdb
}

pub fn cdb_sync_cache() -> [u8; 10] {
    [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

pub fn parse_capacity(reply: &[u8; 8]) -> (u32, u32) {
    let last = u32::from_be_bytes([reply[0], reply[1], reply[2], reply[3]]);
    let block = u32::from_be_bytes([reply[4], reply[5], reply[6], reply[7]]);
    (last, block)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdbs_are_big_endian_on_the_wire() {
        assert_eq!(cdb_read10(0x0123_4567, 0x0080), [0x28, 0, 0x01, 0x23, 0x45, 0x67, 0, 0, 0x80, 0]);
        assert_eq!(cdb_write10(0x0000_0080, 0x0001), [0x2a, 0, 0, 0, 0, 0x80, 0, 0, 1, 0]);
        assert_eq!(cdb_sync_cache(), [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(cdb_request_sense(), [0x03, 0, 0, 0, 18, 0]);
    }

    #[test]
    fn capacity_reply_is_last_lba_and_block_size() {
        assert_eq!(parse_capacity(&[0x00, 0x03, 0xff, 0xff, 0, 0, 0x02, 0x00]), (0x0003_ffff, 512));
    }

    #[test]
    fn geometry_checks_refuse_bad_requests() {
        let esp = unsafe { Esp::new(core::ptr::null_mut(), || 0) };
        let mut disk = ScsiDisk { esp, block_size: 512, blocks: 1000, faulted: false };
        assert_eq!(disk.check(999, 512), Ok((999, 1)));
        assert_eq!(disk.check(1000, 512), Err(Error::Bounds));
        assert_eq!(disk.check(0, 0), Err(Error::Invalid));
        assert_eq!(disk.check(0, 513), Err(Error::Invalid));
        disk.faulted = true;
        assert_eq!(disk.check(0, 512), Err(Error::Faulted));
    }
}
