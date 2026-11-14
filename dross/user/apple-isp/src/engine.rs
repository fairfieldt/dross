// SPDX-License-Identifier: GPL-2.0-only
//! The ISP session state machine, over a `Hw` that supplies registers, memory and time: power, firmware boot,
//! channels, commands, buffer exchange and shutdown. The driver gives it the real hardware; tests give it a
//! simulated firmware. Sequence follows Asahi Linux's apple-isp driver (see lib.rs).
use crate::{
    ACK, BOOTARGS_BYTES, BUFFER_ACK, BUFFER_COMMAND, BUFFER_RENDER, BootArgs, Buffer, CHANNEL_DESCRIPTION_BYTES, Channel,
    ChannelKind, Command, Controls, FRAME_RATE_MAX, IMX558_VERSION, IPC_BYTES, MAGIC_READY, MAGIC_REQUEST, MESSAGE_BYTES, META_BYTES, POOL_BUFFERS,
    POOL_META, POOL_META_CAPTURE, POOL_RENDERED, Preset, SETFILE_BYTES, command, decode_buffers, encode_buffers, frame_rate_min, get16,
    get32, report_pending,
};
use alloc::{format, string::String, vec::Vec};

/// Register blocks. Offsets within each follow Linux isp-regs.h.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Block {
    /// The coprocessor block's first page: fabric words.
    Low,
    /// Its page at 0x1010000: EDPRCR.
    Debug,
    /// Its page at 0x1400000: control, status and interrupt masks.
    Control,
    Mbox,
    Gpio,
    Mbox2,
    /// The PMGR page of the ISP's own power domains, eight bytes apart.
    Power,
}
pub const FABRIC: [u64; 4] = [0x738, 0x798, 0x7f8, 0x858];
pub const EDPRCR: u64 = 0x310;
pub const CONTROL: u64 = 0x44;
pub const STATUS: u64 = 0x48;
pub const IRQ_MASKS: u64 = 0xa00;
pub const RUN: u32 = 0x10;
pub const MBOX_INTERRUPT: u64 = 0;
pub const MBOX_ENABLE: u64 = 4;
pub const MBOX2_DOORBELL: u64 = 0;
pub const MBOX2_ACK: u64 = 0xc;
pub const GPIO_CLOCK: u64 = 0x20;
/// isp_set0..2, isp_fe, isp_set4..12, in the order they are raised.
pub const POWER_SETS: usize = 13;
/// The domains Asahi marks `apple,force-disable` and `apple,force-reset`.
const FORCED: [usize; 2] = [1, 2];
const PMGR_PS_RESET: u32 = 1 << 12;
const PMGR_DEV_DISABLE: u32 = 1 << 10;
const PMGR_FLAGS: u32 = 3 << 8;
const PMGR_AUTO_ENABLE: u32 = 1 << 28;
pub const FRAME_BUFFERS: usize = 4;
const COMMAND_MS: u64 = 3_000;

/// Memory the firmware can reach: its device address, where this program sees it, and its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub iova: u64,
    pub at: u64,
    pub len: usize,
}
impl Memory {
    /// # Safety
    /// `at` is mapped for `len` bytes for as long as the slice is used.
    unsafe fn slice(&self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.at as *mut u8, self.len) }
    }
}

pub trait Hw {
    fn read(&mut self, block: Block, offset: u64) -> u32;
    fn write(&mut self, block: Block, offset: u64, value: u32);
    /// Monotonic nanoseconds.
    fn clock(&mut self) -> u64;
    fn sleep(&mut self, ms: u64);
    fn log(&mut self, line: &str);
    /// Takes the ISP's DMA group for a session: the kernel raises isp_sys, programs the DARTs and maps the
    /// firmware. Addresses of `allocate` start again at the top of the firmware's heap.
    fn open(&mut self) -> Result<(), String>;
    /// Frees every allocation and gives the DMA group back. With the inner domains off the kernel then turns
    /// isp_sys off, as Linux does between sessions: with it left on the next session could not start. Only
    /// with the coprocessor stopped. False if anything stayed mapped.
    fn close(&mut self) -> bool;
    /// New zeroed memory mapped for the firmware until `close`. Addresses rise from the top of the
    /// firmware's heap: the first allocation is exactly there.
    fn allocate(&mut self, bytes: usize) -> Result<Memory, String>;
    /// Fresh zeroed memory for one session's frames, each of `bytes`, mapped for the firmware.
    fn map_frames(&mut self, bytes: usize, count: usize) -> Result<Vec<Memory>, String>;
    /// Takes the session's frame memory away from the firmware. False if any stayed mapped.
    fn unmap_frames(&mut self) -> bool;
}

/// Memory mapped for the firmware. `free` buffers are kept for the next session's request of that size.
struct Surface {
    memory: Memory,
    free: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Not with the firmware: to be submitted.
    Idle,
    Firmware,
    /// Finished, waiting to be taken.
    Ready,
    Client,
}
/// One session's frame buffer.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub memory: Memory,
    pub owner: Owner,
    pub sequence: u64,
    pub timestamp: u64,
}

pub struct Engine<H: Hw> {
    pub hw: H,
    heap_top: u64,
    platform: u32,
    surfaces: Vec<Surface>,
    ipc: Option<Memory>,
    channels: Vec<(Channel, u64)>,
    command_iova: u64,
    command_at: u64,
    pub firmware_log: bool,
    log_lines: u32,
    meta: Vec<(u64, bool)>,
    pub frames: Vec<Frame>,
    failed: Option<String>,
    calibration: Option<Vec<u8>>,
    calibration_iova: u64,
    /// The preset being streamed.
    pub streaming: Option<Preset>,
    /// The ISP's inner power domains are up: only then do the coprocessor's registers answer. Touching
    /// them before never returns on hardware.
    powered: bool,
    /// The DMA group is taken (`Hw::open`).
    open: bool,
    booted: bool,
    identified: bool,
    /// Frames finished in this session.
    pub sequence: u64,
    pub sessions: u32,
    /// Applied to every session; changed live by `set_controls`.
    pub controls: Controls,
}

impl<H: Hw> Engine<H> {
    /// `heap_top`: the device address where the firmware's own heap ends. `calibration`: the sensor's set file.
    pub fn new(hw: H, heap_top: u64, platform: u32, calibration: Option<Vec<u8>>) -> Self {
        Self { hw, heap_top, platform, surfaces: Vec::new(), ipc: None, channels: Vec::new(), command_iova: 0, command_at: 0,
            firmware_log: false, log_lines: 0, meta: Vec::new(), frames: Vec::new(), failed: None, calibration, calibration_iova: 0,
            streaming: None, powered: false, open: false, booted: false, identified: false, sequence: 0, sessions: 0,
            controls: Controls::default() }
    }

    /// The coprocessor is running. Known only while the ISP is powered; otherwise it cannot be.
    pub fn running(&mut self) -> bool {
        self.powered && self.hw.read(Block::Control, CONTROL) & RUN != 0
    }

    /// One PMGR power-state word: request active or off, as Linux's apple_pmgr_ps_set does (asahi
    /// drivers/pmdomain/apple/pmgr-pwrstate.c). `isp_set1` and `isp_set2` are `apple,force-disable` and
    /// `apple,force-reset`: while still powered they get DEV_DISABLE and PS_RESET before they go off, and both
    /// are cleared when they come on. Turned off without that they stay off, busy, until reboot
    /// (results/apple-m2/m2-camera/run-277*).
    fn power(&mut self, index: usize, on: bool) -> bool {
        let at = index as u64 * 8;
        let target = if on { 0xf } else { 0 };
        let word = self.hw.read(Block::Power, at);
        if !on && FORCED.contains(&index) {
            let pre = word & !(PMGR_AUTO_ENABLE | PMGR_FLAGS) | PMGR_DEV_DISABLE | PMGR_PS_RESET;
            self.hw.write(Block::Power, at, pre);
            if !self.wait_power(at, |w| w & (PMGR_DEV_DISABLE | PMGR_PS_RESET) == PMGR_DEV_DISABLE | PMGR_PS_RESET) { return false; }
        }
        let word = self.hw.read(Block::Power, at) & !(PMGR_DEV_DISABLE | PMGR_PS_RESET | PMGR_AUTO_ENABLE | PMGR_FLAGS | 0xf) | target;
        self.hw.write(Block::Power, at, word);
        if !self.wait_power(at, |w| w >> 4 & 0xf == target) { return false; }
        // As Linux: hardware power management may gate an idle domain that is on; a no-op where not implemented.
        if on { self.hw.write(Block::Power, at, word | PMGR_AUTO_ENABLE); }
        true
    }

    fn wait_power(&mut self, at: u64, done: impl Fn(u32) -> bool) -> bool {
        let until = self.hw.clock() + 50_000_000;
        while !done(self.hw.read(Block::Power, at)) {
            if self.hw.clock() >= until { return false; }
            self.hw.sleep(1);
        }
        true
    }

    fn wait_gpio(&mut self, index: u64, value: u32, what: &str) -> Result<(), String> {
        let until = self.hw.clock() + 1_000_000_000;
        loop {
            let seen = self.hw.read(Block::Gpio, index * 4);
            if seen == value { return Ok(()); }
            if self.hw.clock() >= until { return Err(format!("{what}: GPIO {index} is {seen:#x}, not {value:#x}")); }
            self.hw.sleep(1);
        }
    }

    /// Zeroed memory mapped for the firmware: a buffer of that size freed earlier in the session, or new.
    fn allocate(&mut self, bytes: usize) -> Result<Memory, String> {
        let size = bytes.next_multiple_of(16384);
        if let Some(surface) = self.surfaces.iter_mut().find(|s| s.free && s.memory.len == size) {
            surface.free = false;
            // SAFETY: allocated by `Hw::allocate`, which keeps it mapped; the coprocessor is stopped or was just reset.
            unsafe { surface.memory.slice() }.fill(0);
            return Ok(surface.memory);
        }
        let memory = self.hw.allocate(bytes)?;
        self.surfaces.push(Surface { memory, free: false });
        Ok(memory)
    }

    /// The CPU address of `bytes` at a device address the firmware named, if it lies in one live buffer.
    fn translate(&self, iova: u64, bytes: usize) -> Option<u64> {
        self.surfaces.iter().filter(|s| !s.free).map(|s| &s.memory).chain(&self.ipc)
            .find(|m| iova >= m.iova && iova - m.iova + bytes as u64 <= m.len as u64)
            .map(|m| m.at + (iova - m.iova))
    }

    fn read_message(&self, channel: usize) -> [u64; 3] {
        let (c, at) = &self.channels[channel];
        let slot = (at + c.slot() as u64) as *const u64;
        // SAFETY: the slot lies in the channel's mapped ring; the firmware may write it concurrently.
        unsafe { [slot.read_volatile(), slot.add(1).read_volatile(), slot.add(2).read_volatile()] }
    }

    /// Writes a message with its first word last: that word marks the message valid.
    fn write_message(&mut self, channel: usize, message: [u64; 3]) {
        let (c, at) = &self.channels[channel];
        let (slot, doorbell) = ((at + c.slot() as u64) as *mut u64, c.doorbell);
        // SAFETY: as in read_message.
        unsafe {
            for word in 1..MESSAGE_BYTES / 8 { slot.add(word).write_volatile(*message.get(word).unwrap_or(&0)); }
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            slot.write_volatile(message[0]);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.hw.write(Block::Mbox2, MBOX2_DOORBELL, doorbell);
    }

    fn channel(&self, name: &str) -> usize {
        self.channels.iter().position(|(c, _)| c.name.eq_ignore_ascii_case(name)).unwrap()
    }

    /// Answers everything the firmware has asked for: memory, log lines and returned buffers.
    fn service(&mut self) {
        let pending = self.hw.read(Block::Mbox, MBOX_INTERRUPT);
        self.hw.write(Block::Mbox2, MBOX2_ACK, pending);
        for name in ["SHAREDMALLOC", "TERMINAL", "BUF_T2H"] {
            let channel = self.channel(name);
            loop {
                let request = self.read_message(channel);
                if !report_pending(request[0]) { break; }
                let reply = match name {
                    "SHAREDMALLOC" => self.shared_malloc(request),
                    "TERMINAL" => self.terminal(request),
                    _ => self.returned(request),
                };
                self.write_message(channel, reply);
                self.channels[channel].0.advance();
            }
        }
    }

    /// The firmware asks for memory by size (first word zero) or returns it. Returned memory stays
    /// mapped until the session ends: the firmware keeps using some of it, as Linux found.
    fn shared_malloc(&mut self, request: [u64; 3]) -> [u64; 3] {
        if request[0] != 0 { return [request[0] | ACK, 0, 0]; }
        if request[1] == 0 || request[1] > 64 << 20 {
            self.failed.get_or_insert(format!("firmware asked for {:#x} bytes", request[1]));
            return [ACK, 0, 0];
        }
        match self.allocate(request[1] as usize) {
            Ok(memory) => {
                if self.sessions <= 1 {
                    let kind = request[2].to_be_bytes();
                    let name = core::str::from_utf8(&kind).unwrap_or("?").trim_start_matches('\0');
                    self.hw.log(&format!("firmware memory {:#x}+{:#x} for {name}", memory.iova, memory.len));
                }
                [memory.iova | ACK, 0, 0]
            }
            Err(line) => {
                self.failed.get_or_insert(line);
                [ACK, 0, 0]
            }
        }
    }

    fn terminal(&mut self, request: [u64; 3]) -> [u64; 3] {
        let (iova, bytes) = (request[0] & !3, (request[1] as usize).min(240));
        if self.firmware_log && self.log_lines < 400 && bytes != 0 {
            if let Some(at) = self.translate(iova, bytes) {
                // SAFETY: translated into a mapped buffer of at least `bytes`.
                let text = unsafe { core::slice::from_raw_parts(at as *const u8, bytes) };
                let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(bytes)];
                self.log_lines += 1;
                self.hw.log(&format!("firmware: {}", String::from_utf8_lossy(text).trim_end()));
            }
        }
        [ACK, 0, 0]
    }

    fn returned(&mut self, request: [u64; 3]) -> [u64; 3] {
        let bytes = (request[1] as usize).min(IPC_BYTES);
        let list = self.translate(request[0], bytes)
            // SAFETY: translated into a mapped buffer of that length.
            .and_then(|at| decode_buffers(unsafe { core::slice::from_raw_parts(at as *const u8, bytes) }));
        match list {
            Some(buffers) => {
                let now = self.hw.clock();
                for buffer in buffers {
                    let iova = buffer.iovas[0] as u32;
                    if buffer.pool == POOL_META {
                        if let Some(meta) = self.meta.iter_mut().find(|m| m.0 as u32 == iova) { meta.1 = false; }
                    } else if let Some(frame) = self.frames.iter_mut().find(|f| f.memory.iova as u32 == iova && f.owner == Owner::Firmware) {
                        if request[2] == BUFFER_RENDER {
                            self.sequence += 1;
                            (frame.owner, frame.sequence, frame.timestamp) = (Owner::Ready, self.sequence, now);
                        } else {
                            frame.owner = Owner::Idle;
                        }
                    }
                }
            }
            None => self.hw.log(&format!("unreadable buffer list {:#x}+{:#x}", request[0], request[1])),
        }
        [request[0] | ACK, 0, BUFFER_ACK]
    }

    /// Sends on a command channel and waits for the firmware to acknowledge the slot.
    fn send(&mut self, channel: usize, request: [u64; 3], what: &str) -> Result<[u64; 3], String> {
        self.write_message(channel, request);
        let until = self.hw.clock() + COMMAND_MS * 1_000_000;
        loop {
            self.service();
            if let Some(line) = self.failed.take() { return Err(line); }
            let reply = self.read_message(channel);
            if reply[0] == request[0] | ACK {
                self.channels[channel].0.advance();
                return Ok(reply);
            }
            if self.hw.clock() >= until {
                return Err(format!("{what}: no reply to [{:#x}, {:#x}, {:#x}]; slot holds [{:#x}, {:#x}, {:#x}]",
                    request[0], request[1], request[2], reply[0], reply[1], reply[2]));
            }
            self.hw.sleep(1);
        }
    }

    fn command(&mut self, (command, reply): (Command, usize)) -> Result<Vec<u8>, String> {
        let bytes = command.0.len();
        // SAFETY: the command area follows the boot arguments in the IPC buffer, with room to its end.
        unsafe { core::ptr::copy_nonoverlapping(command.0.as_ptr(), self.command_at as *mut u8, bytes); }
        let io_channel = self.channel("IO");
        let what = format!("command {:#06x}", command.opcode());
        let answer = self.send(io_channel, [self.command_iova, bytes as u64, reply as u64], &what)?;
        if self.sessions <= 1 && (answer[1] != bytes as u64 || answer[2] != reply as u64) {
            self.hw.log(&format!("{what} answered [{:#x}, {:#x}]", answer[1], answer[2]));
        }
        let mut out = alloc::vec![0; reply];
        // SAFETY: as above; the firmware finished writing its reply before acknowledging.
        unsafe { core::ptr::copy_nonoverlapping(self.command_at as *const u8, out.as_mut_ptr(), reply); }
        Ok(out)
    }

    /// Hands the firmware every metadata and frame buffer nobody holds.
    fn submit(&mut self, preset: &Preset) -> Result<(), String> {
        let mut buffers = Vec::new();
        for meta in self.meta.iter_mut().filter(|m| !m.1) {
            buffers.push(Buffer { pool: POOL_META, planes: 1, iovas: [meta.0, 0, 0, 0] });
            meta.1 = true;
        }
        for frame in self.frames.iter_mut().filter(|f| f.owner == Owner::Idle) {
            let iova = frame.memory.iova;
            buffers.push(Buffer { pool: POOL_RENDERED, planes: 2, iovas: [iova, iova + preset.luma_bytes() as u64, 0, 0] });
            frame.owner = Owner::Firmware;
        }
        if buffers.is_empty() { return Ok(()); }
        // SAFETY: the command area has room for the pool's sixteen metadata buffers and the frame buffers.
        let area = unsafe { core::slice::from_raw_parts_mut(self.command_at as *mut u8, 0x800) };
        let bytes = encode_buffers(&buffers, area).ok_or("buffer list too long")?;
        let channel = self.channel("BUF_H2T");
        self.send(channel, [self.command_iova, bytes, BUFFER_COMMAND], "buffer submission").map(|_| ())
    }

    fn power_off(&mut self) -> bool {
        (0..POWER_SETS).rev().fold(true, |ok, index| self.power(index, false) && ok)
    }

    fn power_on(&mut self) -> Result<(), String> {
        for index in 0..POWER_SETS {
            if !self.power(index, true) {
                return Err(format!("ISP power domain {index} stayed at {:#x}", self.hw.read(Block::Power, index as u64 * 8)));
            }
        }
        Ok(())
    }

    /// Linux's isp_reset_coproc: the coprocessor must be idle in WFI before it is started.
    fn reset(&mut self) -> Result<(), String> {
        self.hw.write(Block::Debug, EDPRCR, 2);
        for offset in FABRIC { self.hw.write(Block::Low, offset, 0x00ff_00ff); }
        for index in 0..6 { self.hw.write(Block::Control, IRQ_MASKS + index * 4, u32::MAX); }
        for offset in [0x818, 0x81c] {
            for _ in 0..128 {
                if self.hw.read(Block::Low, offset) == 0 { break; }
            }
        }
        let until = self.hw.clock() + 1_000_000_000;
        loop {
            let status = self.hw.read(Block::Control, STATUS);
            if status & 3 != 0 { return Ok(()); }
            if self.hw.clock() >= until { return Err(format!("coprocessor not in WFI: status {status:#x}")); }
            self.hw.sleep(1);
        }
    }

    fn boot(&mut self) -> Result<(), String> {
        let verbose = self.sessions <= 1;
        // The IPC buffer is the first allocation, so it sits at the top of the firmware's own heap.
        let ipc = match self.ipc {
            Some(ipc) => ipc,
            None => {
                let ipc = self.hw.allocate(IPC_BYTES)?;
                if ipc.iova != self.heap_top || ipc.len < IPC_BYTES {
                    return Err(format!("IPC buffer at {:#x}, not the heap top {:#x}", ipc.iova, self.heap_top));
                }
                self.ipc = Some(ipc);
                ipc
            }
        };
        self.hw.write(Block::Gpio, GPIO_CLOCK, 1);
        self.reset()?;
        for index in 0..8 { self.hw.write(Block::Gpio, index * 4, 0); }
        self.hw.write(Block::Mbox, MBOX_ENABLE, 0);
        self.hw.write(Block::Control, CONTROL, 0);
        // SAFETY: mapped for the program's life; the coprocessor is stopped.
        unsafe { ipc.slice() }.fill(0);
        self.hw.write(Block::Control, CONTROL, RUN);
        self.booted = true;
        self.wait_gpio(7, MAGIC_READY, "firmware start")?;
        let (count, offset, extra_bytes) = (self.hw.read(Block::Gpio, 0) as usize, self.hw.read(Block::Gpio, 4) as u64,
            self.hw.read(Block::Gpio, 12) as usize);
        if verbose { self.hw.log(&format!("firmware started: {count} channels, arguments at +{offset:#x}, wants {extra_bytes:#x} bytes")); }
        if count == 0 || count > 16 || offset as usize + 0x40 + BOOTARGS_BYTES + 0x40 + 0x800 > IPC_BYTES
            || extra_bytes == 0 || extra_bytes > 96 << 20 {
            return Err(String::from("unexpected firmware boot parameters"));
        }
        let extra = self.allocate(extra_bytes)?;
        let at = ipc.iova + offset + 0x40;
        let arguments = BootArgs { ipc_iova: ipc.iova, ipc_bytes: IPC_BYTES as u32, shared_base: self.heap_top,
            extra_iova: extra.iova, extra_bytes: extra.len as u64, platform: self.platform, at }.encode();
        // SAFETY: as above; the offset was checked against the buffer's length.
        (unsafe { ipc.slice() })[(offset + 0x40) as usize..][..BOOTARGS_BYTES].copy_from_slice(&arguments);
        self.command_iova = at + BOOTARGS_BYTES as u64 + 0x40;
        self.command_at = ipc.at + (self.command_iova - ipc.iova);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.hw.write(Block::Gpio, 0, at as u32);
        self.hw.write(Block::Gpio, 4, (at >> 32) as u32);
        self.hw.write(Block::Gpio, 7 * 4, MAGIC_REQUEST);
        self.wait_gpio(7, MAGIC_READY, "firmware arguments")?;
        let table = self.hw.read(Block::Gpio, 0) as u64 | (self.hw.read(Block::Gpio, 4) as u64) << 32;
        let at = self.translate(table, count * CHANNEL_DESCRIPTION_BYTES)
            .ok_or_else(|| format!("channel table at {table:#x} is outside the IPC buffer"))?;
        for index in 0..count {
            // SAFETY: translated into the IPC buffer for the whole table.
            let entry = unsafe { core::slice::from_raw_parts((at as usize + index * CHANNEL_DESCRIPTION_BYTES) as *const u8, CHANNEL_DESCRIPTION_BYTES) };
            let channel = Channel::parse(entry).ok_or_else(|| format!("channel {index}: unreadable description"))?;
            let ring = self.translate(channel.iova, channel.bytes())
                .ok_or_else(|| format!("channel {}: ring at {:#x} is outside the IPC buffer", channel.name, channel.iova))?;
            if verbose {
                self.hw.log(&format!("channel {} {:?}, {} slots at {:#x}, doorbell {:#x}", channel.name, channel.kind,
                    channel.slots, channel.iova, channel.doorbell));
            }
            // Command rings start acknowledged, so the firmware sees nothing to do.
            if channel.kind == ChannelKind::Command {
                for slot in 0..channel.slots as usize {
                    // SAFETY: inside the ring just translated.
                    unsafe {
                        core::ptr::write_bytes((ring as usize + slot * MESSAGE_BYTES) as *mut u8, 0, MESSAGE_BYTES);
                        ((ring as usize + slot * MESSAGE_BYTES) as *mut u64).write_volatile(ACK);
                    }
                }
            }
            self.channels.push((channel, ring));
        }
        for name in ["TERMINAL", "IO", "BUF_H2T", "BUF_T2H", "SHAREDMALLOC"] {
            if !self.channels.iter().any(|(c, _)| c.name.eq_ignore_ascii_case(name)) {
                return Err(format!("firmware has no {name} channel"));
            }
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.hw.write(Block::Gpio, 3 * 4, MAGIC_READY);
        self.wait_gpio(3, 0, "firmware channels")?;
        // As Linux, from here the firmware's messages raise the mailbox interrupt; `pump` acknowledges it.
        self.hw.write(Block::Mbox, MBOX_ENABLE, 0xf);
        self.command(command::print_enable(self.firmware_log))?;
        self.command(command::set_pmu_base())?;
        self.command(command::set_dsid_clear_base())?;
        self.command(command::pmp_control_set())?;
        self.command(command::start())?;
        Ok(())
    }

    /// The sensor on channel 0, as the firmware reports it.
    fn identify(&mut self) -> Result<(), String> {
        let config = self.command(command::config_get())?;
        let channels = get32(&config, 0xc);
        if channels == 0 { return Err(String::from("no sensor channel")); }
        let info = self.command(command::info_get(0))?;
        let (version, presets) = (get32(&info, 0x20), get32(&info, 0x60));
        if !self.identified {
            let serial = &info[0x9e..0xb2];
            let serial = core::str::from_utf8(&serial[..serial.iter().position(|&b| b == 0).unwrap_or(serial.len())]).unwrap_or("?");
            self.hw.log(&format!("{channels} sensor channels, timestamp frequency {}; sensor {version:#x}, module {serial}, {presets} configurations",
                get32(&config, 8)));
            for preset in 0..presets.min(16) {
                let c = self.command(command::camera_config_get(0, preset))?;
                self.hw.log(&format!("configuration {preset}: sensor {}x{}, output {}x{}", get16(&c, 0x10), get16(&c, 0x12),
                    get16(&c, 0x14), get16(&c, 0x16)));
            }
        }
        if version != IMX558_VERSION { return Err(format!("sensor {version:#x} is not the IMX558 this driver configures")); }
        self.identified = true;
        Ok(())
    }

    fn configure(&mut self, preset: &Preset) -> Result<(), String> {
        let (x, y, width, height) = preset.crop;
        self.command(command::flicker_sensor_set(0))?;
        if let Some(file) = self.calibration.as_ref().filter(|file| self.calibration_iova == 0 && file.len() <= SETFILE_BYTES).cloned() {
            let memory = self.hw.allocate(SETFILE_BYTES)?;
            // SAFETY: just allocated, of at least SETFILE_BYTES.
            (unsafe { memory.slice() })[..file.len()].copy_from_slice(&file);
            self.calibration_iova = memory.iova;
        }
        if let Some(bytes) = self.calibration.as_ref().filter(|_| self.calibration_iova != 0).map(|file| file.len() as u32) {
            self.command(command::set_file_load(0, self.calibration_iova, bytes))?;
        }
        let steps = [
            command::sbs_enable(0, true), command::camera_config_select(0, preset.config),
            command::buffer_recycle_mode_set(0, 1), command::buffer_recycle_start(0), command::crop_set(0, x, y, width, height),
            command::output_config_set(0, preset.width, preset.height, preset.stride()), command::preview_stream_set(0, 1),
            command::cnr_start(0), command::mbnr_enable(0), command::ae_scene_metering_config_set(0),
            command::ae_metering_mode_set(0, 3), command::ae_stability_set(0, 32), command::ae_stability_to_stable_set(0, 20),
            command::sif_pixel_format_set(0), command::ae_frame_rate_max_set(0, FRAME_RATE_MAX),
            command::temporal_filter_start(0, 1), command::motion_history_start(0), command::temporal_filter_enable(0),
            command::buffer_pool_config_set(0, POOL_META as u16), command::buffer_pool_config_set(0, POOL_META_CAPTURE as u16),
        ];
        for step in steps { self.command(step)?; }
        // The frame-rate floor is part of the stream's setup, as in Linux; the other controls are optional
        // firmware commands, so a refusal is logged and the session goes on.
        self.command(command::ae_frame_rate_min_set(0, frame_rate_min(&self.controls)))?;
        let controls = self.controls;
        if let Err(line) = self.apply_optional(&controls, None) { self.hw.log(&format!("controls: {line}")); }
        Ok(())
    }

    /// The firmware commands for the controls that differ from `previous` (all of them when `None`).
    fn apply_optional(&mut self, controls: &Controls, previous: Option<&Controls>) -> Result<(), String> {
        let changed = |f: fn(&Controls) -> u32| previous.is_none_or(|p| f(p) != f(controls));
        if changed(|c| c.flicker_hz) { self.command(command::ae_flicker_frequency_set(0, controls.flicker_hz))?; }
        if changed(|c| c.scene_white_balance as u32) { self.command(command::semantic_awb_enable(0, controls.scene_white_balance))?; }
        // The firmware's auto-exposure is on from the start: only a change needs a command.
        if previous.is_some_and(|p| p.auto_exposure != controls.auto_exposure) || previous.is_none() && !controls.auto_exposure {
            self.command(if controls.auto_exposure { command::ae_start(0) } else { command::ae_stop(0) })?;
        }
        Ok(())
    }

    /// Changes the controls for this session, if one is on, and the next.
    pub fn set_controls(&mut self, controls: Controls) -> Result<(), String> {
        if !controls.valid() { return Err(String::from("invalid controls")); }
        let previous = self.controls;
        if self.streaming.is_some() {
            if previous.low_light != controls.low_light {
                self.command(command::ae_frame_rate_min_set(0, frame_rate_min(&controls)))?;
            }
            self.apply_optional(&controls, Some(&previous))?;
        }
        self.controls = controls;
        Ok(())
    }

    /// Whether the sensor's calibration file is loaded for sessions.
    pub fn calibrated(&self) -> bool {
        self.calibration.is_some()
    }

    /// Turns the camera on and starts the sensor channel. After an error, call `session_stop`.
    pub fn session_start(&mut self, preset: &Preset) -> Result<(), String> {
        if self.streaming.is_some() || self.booted { return Err(String::from("a session is already on")); }
        let started = self.hw.clock();
        self.sessions += 1;
        self.sequence = 0;
        self.hw.open()?;
        self.open = true;
        self.power_on()?;
        self.powered = true;
        if self.running() { return Err(String::from("coprocessor already running; refusing to take it over")); }
        self.boot()?;
        let booted = self.hw.clock();
        self.identify()?;
        if self.meta.is_empty() {
            for _ in 0..POOL_BUFFERS {
                let iova = self.hw.allocate(META_BYTES as usize)?.iova;
                self.meta.push((iova, false));
            }
        }
        let memory = self.hw.map_frames(preset.frame_bytes(), FRAME_BUFFERS)?;
        self.frames = memory.into_iter().map(|memory| Frame { memory, owner: Owner::Idle, sequence: 0, timestamp: 0 }).collect();
        self.configure(preset)?;
        self.submit(preset)?;
        self.command(command::channel_start(0))?;
        self.streaming = Some(*preset);
        let now = self.hw.clock();
        self.hw.log(&format!("session {}: streaming {}x{}; firmware up in {} ms, sensor started after {} ms{}", self.sessions,
            preset.width, preset.height, (booted - started) / 1_000_000, (now - started) / 1_000_000,
            if self.calibration_iova != 0 { ", calibrated" } else { ", uncalibrated" }));
        Ok(())
    }

    /// Answers the firmware and gives it back every buffer nobody holds. Keeps only the newest finished frame.
    pub fn pump(&mut self) -> Result<(), String> {
        let Some(preset) = self.streaming else { return Ok(()) };
        self.service();
        if let Some(line) = self.failed.take() { return Err(line); }
        let newest = self.frames.iter().filter(|f| f.owner == Owner::Ready).map(|f| f.sequence).max();
        for frame in self.frames.iter_mut().filter(|f| f.owner == Owner::Ready && Some(f.sequence) != newest) {
            frame.owner = Owner::Idle;
        }
        self.submit(&preset)
    }

    /// The newest finished frame not yet taken: its index. It stays out of the firmware's hands until `release`.
    pub fn take(&mut self) -> Option<usize> {
        let (index, frame) = self.frames.iter_mut().enumerate().filter(|(_, f)| f.owner == Owner::Ready).max_by_key(|(_, f)| f.sequence)?;
        frame.owner = Owner::Client;
        Some(index)
    }

    pub fn release(&mut self, index: usize) {
        if let Some(frame) = self.frames.get_mut(index).filter(|f| f.owner == Owner::Client) { frame.owner = Owner::Idle; }
    }

    /// Stops the sensor, suspends the firmware, stops the coprocessor, turns the ISP's power domains off,
    /// unmaps the session's frame memory and gives the DMA group back. Safe to call in any state.
    pub fn session_stop(&mut self) -> Result<(), String> {
        let mut result = Ok(());
        if self.streaming.take().is_some() {
            result = self.command(command::channel_stop(0)).and_then(|_| self.command(command::buffer_return(0))).map(|_| ());
        }
        if self.booted && !self.channels.is_empty() {
            self.hw.write(Block::Gpio, 0, MAGIC_REQUEST);
            let suspended = self.command(command::suspend()).map(|_| ())
                .and_then(|()| self.wait_gpio(0, MAGIC_READY, "firmware suspend"));
            result = result.and(suspended);
        }
        if self.powered {
            self.hw.write(Block::Mbox, MBOX_ENABLE, 0);
            self.hw.write(Block::Control, CONTROL, 0);
        }
        let running = self.running();
        let off = self.power_off();
        self.powered = false;
        self.booted = false;
        self.channels.clear();
        self.failed = None;
        for meta in &mut self.meta { meta.1 = false; }
        // A coprocessor that may still run keeps everything it was given: nothing else may reuse those pages.
        let unmapped = !running && self.hw.unmap_frames();
        self.frames.clear();
        // Everything the firmware was given goes with the DMA group, so the kernel can turn isp_sys off.
        let closed = !self.open || !running && off && unmapped && {
            self.surfaces.clear();
            self.ipc = None;
            self.meta.clear();
            self.calibration_iova = 0;
            self.open = false;
            self.hw.close()
        };
        match result {
            Ok(()) if running => Err(String::from("coprocessor still running")),
            Ok(()) if !off => Err(String::from("an ISP power domain stayed on")),
            Ok(()) if !unmapped => Err(String::from("frame memory stayed mapped for the device")),
            Ok(()) if !closed => Err(String::from("firmware memory stayed mapped for the device")),
            other => other,
        }
    }
}
