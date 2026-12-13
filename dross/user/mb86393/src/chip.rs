//! The MB86393's two register spaces and what the host does with them directly: the reset, the microcode's load and
//! start, interrupts and the DMA engine. Each step follows Sony's XP driver (SONYMCAP.sys 2.1.9.4181); the function
//! it follows is named as `XP 0x....` (its address in the driver), and vaio/CAMERA.md says what each one does.
//!
//! I/O BAR 0 holds the control registers. Memory BAR 1 is a 1 MB window: a 256 KB aperture onto the chip's own
//! address space (moved with `APERTURE_BASE`), the doorbells and the two mailboxes. Every window access is followed
//! by a read of the status register; bit 6 there says the access failed, and it is cleared and the access tried
//! again, up to five times (XP 0x18b50, 0x18ba8).
use crate::Fault;

/// The function's registers, its DMA memory and time, as the driver's process (or a test's model) has them.
pub trait Bus {
    /// A control register (a dword in I/O BAR 0).
    fn control_read(&mut self, offset: u16) -> u32;
    fn control_write(&mut self, offset: u16, value: u32);
    /// A dword in the memory window (BAR 1).
    fn window_read(&mut self, offset: u32) -> u32;
    fn window_write(&mut self, offset: u32, value: u32);
    /// Monotonic microseconds.
    fn now_us(&mut self) -> u64;
    /// Sleeps until `until_us`, or less when an interrupt (or anything else the driver waits for) comes first.
    /// True when the interrupt line woke it.
    fn wait(&mut self, until_us: u64) -> bool;
    /// Answers the shared interrupt line. Called after each `wait`, once the chip's own state is read and cleared.
    fn answered(&mut self) {}
    /// Init asked the driver to stop: long waits give up.
    fn stopping(&mut self) -> bool {
        false
    }
    /// The DMA chunks: `CHUNKS` buffers of `CHUNK_BYTES`, each physically contiguous below 4 GB.
    fn chunk_address(&self, index: usize) -> u32;
    fn chunk(&self, index: usize) -> &[u8];
}

/// Control registers (I/O BAR 0).
pub mod control {
    /// Interrupt status. Bit 0: a message from the firmware; bit 4: a DMA transfer finished; bits 6 and 7: errors,
    /// cleared by writing them back (bit 6 is the window's failed access).
    pub const STATUS: u16 = 0x00;
    /// Which status bits interrupt: XP enables `MESSAGE | DMA_DONE` (0x11).
    pub const ENABLE: u16 = 0x04;
    /// Written 0x8000_0000 in the reset and the power-down (XP 0x13e36, 0x1502c); what it does isn't known.
    pub const RESET_14: u16 = 0x14;
    /// The DMA engine: 0x30701 then 0x30703 starts a transfer; bit 3 written acknowledges its end.
    pub const DMA_CONTROL: u16 = 0x40;
    /// Where the transfer goes (a physical address) and how many bytes.
    pub const DMA_ADDRESS: u16 = 0x44;
    pub const DMA_LENGTH: u16 = 0x48;
    /// General purpose outputs. The top byte holds the chip's resets (released in steps by `reset`, cleared by the
    /// power-down); bit 2 powers the video decoder; bit 7 is the TV tuner's power (set: off).
    pub const GPIO: u16 = 0x80;
    /// General purpose inputs. Bit 6 clear: the port replicator is attached; bit 0: S-Video.
    pub const GPIO_IN: u16 = 0x84;
    /// The ports the driver needs from BAR 0.
    pub const PORTS: u16 = 0x88;

    pub const MESSAGE: u32 = 1 << 0;
    pub const DMA_DONE: u32 = 1 << 4;
    pub const WINDOW_ERROR: u32 = 1 << 6;
    pub const ERROR: u32 = 1 << 7;
    pub const INTERRUPTS: u32 = MESSAGE | DMA_DONE;
    pub const DECODER_POWER: u32 = 1 << 2;
}

/// The memory window (BAR 1).
pub mod window {
    /// The 256 KB aperture onto the chip's address space; its first word is where the microcode's signature is read.
    pub const APERTURE: u32 = 0x8_0000;
    pub const APERTURE_BYTES: u32 = 0x4_0000;
    /// The command the host sends, and the firmware's answer or message.
    pub const COMMAND: u32 = 0x8_0100;
    pub const ANSWER: u32 = 0x8_0200;
    /// Something of the firmware's own, which XP logs when an answer is late.
    pub const DEBUG: u32 = 0x8_0500;
    /// Which part of the chip's address space the aperture shows.
    pub const APERTURE_BASE: u32 = 0xd_0000;
    /// Nonzero: the firmware has written a message to `ANSWER`. The host writes it back to zero.
    pub const TO_HOST: u32 = 0xe_0820;
    /// The host writes 1: a command is in `COMMAND` (and, after a load, the firmware starts).
    pub const TO_CHIP: u32 = 0xe_0840;
    /// Nonzero while a command is in hand: the host sends only when it reads zero, and writes it zero after each
    /// answer. A failed read of it counts as zero (XP 0x18ba8). XP reads it nowhere else (0x16b8f only), and on the
    /// VAIO a read that returns zero leaves it set until the host writes zero (stage 2b), so it is read only to take
    /// the mailbox: `Chip::take_mailbox`.
    pub const BUSY: u32 = 0xe_0880;
    /// The window's size (BAR 1).
    pub const BYTES: u32 = 0x10_0000;
}

/// The first word of the microcode, "MB86", which the aperture shows once it is loaded.
pub const LOADED: u32 = 0x4d42_3836;
/// Its complement, which the firmware writes there once it runs.
pub const RUNNING: u32 = !LOADED;
/// Where the microcode goes in the chip's address space.
pub const MICROCODE_BASE: u32 = 0x0800_0000;
/// DMA transfers are 64 KB (XP 0x17a65), in two chunks taken in turn.
pub const CHUNK_BYTES: u32 = 0x1_0000;
pub const CHUNKS: usize = 2;
const DMA_ARM: u32 = 0x3_0701;
const DMA_GO: u32 = 0x3_0703;
const DMA_ACK: u32 = 1 << 3;
/// The DMA engine's resting value after a reset (XP 0x13e36, 0x206c7).
const DMA_IDLE: u32 = 0x709;

/// What the interrupt status said, once handled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    /// A DMA transfer finished (acknowledged).
    pub dma_done: bool,
    /// The firmware wrote a message to `ANSWER` (its doorbell cleared).
    pub message: bool,
    /// Error bits 6 and 7, cleared.
    pub errors: u32,
    /// The status register showed something enabled: the interrupt was this chip's.
    pub ours: bool,
}

pub struct Chip<B: Bus> {
    pub bus: B,
    /// Window accesses that failed (status bit 6) and were tried again.
    pub window_errors: u32,
    /// Checks of the chip's status (`service`) that found something of its pending, and that found nothing.
    pub interrupts: (u64, u64),
    /// Wakes by the interrupt line with the chip's status pending, and without (another device's: the line is
    /// shared, or the chip's already taken by a check in between).
    pub line_wakes: (u64, u64),
    /// Messages the firmware rang for (its doorbell read nonzero in `service`), for a kit's trace.
    pub messages: u32,
    /// Status kept by `service` for whoever waits on it.
    dma_done: bool,
    message: bool,
    /// The interrupt enable as last written (it reads back, but this saves the port read on every interrupt).
    enabled: u32,
}

impl<B: Bus> Chip<B> {
    pub fn new(bus: B) -> Self {
        Self { bus, window_errors: 0, interrupts: (0, 0), line_wakes: (0, 0), messages: 0, dma_done: false, message: false, enabled: 0 }
    }

    /// A window dword, read again while the status register says the read failed (XP 0x18ba8). A failed read of
    /// `BUSY` counts as zero.
    pub fn read(&mut self, offset: u32) -> u32 {
        let mut value = 0;
        for _ in 0..5 {
            value = self.bus.window_read(offset);
            if self.bus.control_read(control::STATUS) & control::WINDOW_ERROR == 0 {
                return value;
            }
            self.bus.control_write(control::STATUS, control::WINDOW_ERROR);
            self.window_errors += 1;
            if offset == window::BUSY {
                return 0;
            }
        }
        value
    }

    /// The one read of `BUSY`, before a command (XP 0x16b8f): what it returned, and whether the read failed (status
    /// bit 6, cleared here; XP then counts the mailbox free, 0x18ba8). A read that returns zero may be what takes the
    /// mailbox, so nothing else reads it.
    pub fn take_mailbox(&mut self) -> (u32, bool) {
        let value = self.bus.window_read(window::BUSY);
        let failed = self.bus.control_read(control::STATUS) & control::WINDOW_ERROR != 0;
        if failed {
            self.bus.control_write(control::STATUS, control::WINDOW_ERROR);
            self.window_errors += 1;
        }
        (value, failed)
    }

    /// A window dword, written again while the status register says the write failed (XP 0x18b50).
    pub fn write(&mut self, offset: u32, value: u32) {
        for _ in 0..5 {
            self.bus.window_write(offset, value);
            if self.bus.control_read(control::STATUS) & control::WINDOW_ERROR == 0 {
                return;
            }
            self.bus.control_write(control::STATUS, control::WINDOW_ERROR);
            self.window_errors += 1;
        }
    }

    /// Waits `us` microseconds, handling the chip's interrupts and answering the line on every wake.
    pub fn pause(&mut self, us: u64) {
        let until = self.bus.now_us() + us;
        loop {
            self.wait_once(until);
            if self.bus.now_us() >= until {
                return;
            }
        }
    }

    /// Waits until `until_us` or the next wake, whichever comes first, then handles the chip's interrupts and
    /// answers the line: the driver's one way to sleep, so that the shared line is never kept shut.
    pub fn wait_once(&mut self, until_us: u64) {
        let line = self.bus.wait(until_us);
        let found = self.service();
        if line {
            if found.ours {
                self.line_wakes.0 += 1;
            } else {
                self.line_wakes.1 += 1;
            }
        }
        self.bus.answered();
    }

    /// Waits until `done` says so, `us` microseconds pass or init asks the driver to stop, checking every `step_us`.
    /// Returns the last value `done` was given, if it was accepted.
    pub fn poll<T>(&mut self, us: u64, step_us: u64, mut done: impl FnMut(&mut Self) -> Option<T>) -> Option<T> {
        let until = self.bus.now_us() + us;
        loop {
            if let Some(value) = done(self) {
                return Some(value);
            }
            if self.bus.now_us() >= until || self.bus.stopping() {
                return None;
            }
            self.pause(step_us);
        }
    }

    /// The interrupt handler (XP 0x15dc2): reads what is pending and enabled, acknowledges a finished DMA transfer,
    /// takes the firmware's doorbell and clears the error bits. What it found is also kept for `take_dma` and
    /// `take_message`.
    pub fn service(&mut self) -> Pending {
        let status = self.bus.control_read(control::STATUS);
        let pending = status & self.enabled;
        let mut found = Pending { ours: pending != 0, ..Pending::default() };
        if pending & control::DMA_DONE != 0 {
            let dma = self.bus.control_read(control::DMA_CONTROL);
            self.bus.control_write(control::DMA_CONTROL, dma | DMA_ACK);
            found.dma_done = true;
        }
        if pending & control::MESSAGE != 0 {
            found.message = self.read(window::TO_HOST) != 0;
            self.write(window::TO_HOST, 0);
            self.messages += found.message as u32;
        }
        let errors = pending & (control::WINDOW_ERROR | control::ERROR);
        if errors != 0 {
            self.bus.control_write(control::STATUS, errors);
            found.errors = errors;
        }
        if found.ours {
            self.interrupts.0 += 1;
        } else {
            self.interrupts.1 += 1;
        }
        self.dma_done |= found.dma_done;
        self.message |= found.message;
        found
    }

    /// Whether the firmware's doorbell is rung, read directly (and cleared) rather than from the interrupt status.
    pub fn doorbell(&mut self) -> bool {
        if self.read(window::TO_HOST) == 0 {
            return false;
        }
        self.write(window::TO_HOST, 0);
        self.messages += 1;
        true
    }

    /// Whether a DMA transfer has finished since the last call.
    pub fn take_dma(&mut self) -> bool {
        core::mem::take(&mut self.dma_done)
    }

    /// Whether the firmware has written a message since the last call.
    pub fn take_message(&mut self) -> bool {
        core::mem::take(&mut self.message)
    }

    fn set_enable(&mut self, value: u32) {
        self.enabled = value;
        self.bus.control_write(control::ENABLE, value);
    }

    /// The hardware reset (XP 0x13e36) and the outputs' first state (XP 0x1dede): interrupts off, the resets
    /// released in three steps a millisecond apart, the DMA engine reset, the decoder and tuner off.
    pub fn reset(&mut self) {
        self.set_enable(0);
        for (value, pause) in [(0x00ff_0100, false), (0x08ff_0100, true), (0x48ff_0100, true), (0xc8ff_01ff, false)] {
            self.bus.control_write(control::GPIO, value);
            if pause {
                self.pause(1_000);
            }
        }
        self.set_enable(0);
        self.quiet();
        let gpio = self.bus.control_read(control::GPIO);
        self.bus.control_write(control::GPIO, ((gpio >> 16) & 0xffe7) << 16 | 0xbeba);
        self.dma_done = false;
        self.message = false;
    }

    /// The error bits cleared and the DMA engine reset to rest (the reset's and the power-down's common part).
    fn quiet(&mut self) {
        for _ in 0..2 {
            self.bus.control_write(control::RESET_14, 0x8000_0000);
            self.bus.control_write(control::STATUS, control::WINDOW_ERROR | control::ERROR);
        }
        for value in [0, DMA_ACK, DMA_IDLE] {
            self.bus.control_write(control::DMA_CONTROL, value);
        }
    }

    /// Copies the microcode into the chip (XP 0x13bd0): each word big-endian at `MICROCODE_BASE` onwards, through the
    /// aperture. The first word is read back as "MB86", written again up to four times if it isn't. Returns what
    /// that read found.
    pub fn load(&mut self, microcode: &[u8]) -> u32 {
        self.write(window::APERTURE_BASE, 0);
        let mut first = 0;
        for (index, word) in microcode.chunks(4).enumerate() {
            let mut bytes = [0u8; 4];
            bytes[..word.len()].copy_from_slice(word);
            let value = u32::from_be_bytes(bytes);
            let address = MICROCODE_BASE + index as u32 * 4;
            let at = window::APERTURE | (address & (window::APERTURE_BYTES - 1));
            self.write(window::APERTURE_BASE, address);
            self.write(at, value);
            if index == 0 {
                for _ in 0..5 {
                    first = self.read(window::APERTURE);
                    if first == LOADED {
                        break;
                    }
                    self.write(at, value);
                }
            }
        }
        self.write(window::APERTURE_BASE, 0);
        first
    }

    /// Resets the chip, loads the microcode and starts it (XP 0x13fa7): up to five loads until the aperture shows
    /// "MB86", then the doorbell, then up to 10 s for the firmware to write the complement. Leaves the chip's
    /// interrupts on. Returns how long the firmware took to start, in milliseconds.
    pub fn boot(&mut self, microcode: &[u8]) -> Result<u32, Fault> {
        let mut read = 0;
        for _ in 0..5 {
            self.reset();
            self.load(microcode);
            read = self.read(window::APERTURE);
            if read == LOADED {
                break;
            }
        }
        if read != LOADED {
            return Err(Fault::NotLoaded { read });
        }
        self.write(window::TO_CHIP, 1);
        let started = self.bus.now_us();
        let running = self.poll(10_000_000, 100_000, |chip| {
            let read = chip.read(window::APERTURE);
            (read == RUNNING).then_some(read)
        });
        if running.is_none() {
            return Err(Fault::NotRunning { read: self.read(window::APERTURE) });
        }
        let took = ((self.bus.now_us() - started) / 1_000) as u32;
        // Whatever the firmware raised while it started (XP 0x13fa7's end), then its interrupts on.
        let status = self.bus.control_read(control::STATUS);
        if status & control::DMA_DONE != 0 {
            let dma = self.bus.control_read(control::DMA_CONTROL);
            self.bus.control_write(control::DMA_CONTROL, dma | DMA_ACK);
        }
        if status & control::MESSAGE != 0 {
            self.write(window::TO_HOST, 0);
        }
        if status & (control::WINDOW_ERROR | control::ERROR) != 0 {
            self.bus.control_write(control::STATUS, status & (control::WINDOW_ERROR | control::ERROR));
        }
        self.set_enable(control::INTERRUPTS);
        Ok(took)
    }

    /// Interrupts off, the DMA engine reset and the chip held in reset (XP 0x1502c, the driver's D3): nothing runs
    /// and nothing reaches memory until the next `boot`.
    pub fn power_down(&mut self) {
        self.set_enable(0);
        self.quiet();
        let gpio = self.bus.control_read(control::GPIO);
        self.bus.control_write(control::GPIO, gpio & 0x00ff_ffff);
        self.dma_done = false;
        self.message = false;
    }

    /// Read back only the control ports. The VAIO's stage 1 read 0x701 in DMA_CONTROL
    /// while held in reset (vaio/CAMERA.md); never probe the memory window in this state.
    pub fn held_off(&mut self) -> bool {
        self.bus.control_read(control::ENABLE) == 0
            && self.bus.control_read(control::GPIO) >> 24 == 0
            && self.bus.control_read(control::DMA_CONTROL) == DMA_IDLE & !DMA_ACK
    }

    /// The video decoder's power (GPIO bit 2), with the 10 ms XP gives it to come up.
    pub fn decoder_power(&mut self, on: bool) {
        let gpio = self.bus.control_read(control::GPIO);
        let value = if on { gpio | control::DECODER_POWER } else { gpio & !control::DECODER_POWER };
        self.bus.control_write(control::GPIO, value);
        if on {
            self.pause(10_000);
        }
    }

    /// Starts one 64 KB DMA transfer into chunk `index` (XP 0x17a65).
    pub fn dma_start(&mut self, index: usize) {
        let address = self.bus.chunk_address(index);
        self.bus.control_write(control::DMA_ADDRESS, address);
        self.bus.control_write(control::DMA_LENGTH, CHUNK_BYTES);
        self.bus.control_write(control::DMA_CONTROL, DMA_ARM);
        self.bus.control_write(control::DMA_CONTROL, DMA_GO);
    }

    /// Stops the DMA engine, a transfer under way or not (XP 0x206c7, at a stream's close; XP resets it only when
    /// bits 0 or 1 read set, which they do after the reset's 0x709). Returns what the register reads after, which XP
    /// logs: bits 0 and 1 clear is taken as stopped.
    pub fn dma_reset(&mut self) -> u32 {
        for value in [0, 4, DMA_ACK, 0x700] {
            self.bus.control_write(control::DMA_CONTROL, value);
        }
        self.dma_done = false;
        self.bus.control_read(control::DMA_CONTROL)
    }
}
