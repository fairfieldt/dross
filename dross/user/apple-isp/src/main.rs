// SPDX-License-Identifier: GPL-2.0-only
//! apple-isp: the M2 Air's built-in camera, behind its ISP coprocessor.
//!
//! iBoot loads the ISP firmware and m1n1 reserves its heap; the kernel maps both in the ISP's DARTs when this
//! program takes the DMA group, and raises isp_sys. The camera is off until a client starts it. A session
//! raises the ISP's own power domains, boots the firmware through its three GPIO handshakes, answers its
//! memory requests, configures the sensor and exchanges frame buffers. Ending a session stops the sensor
//! channel, suspends the firmware, stops the coprocessor and turns the ISP's power domains off; the frame
//! buffers a client was given are unmapped from the device, so nothing writes them afterwards.
//! Sequence and layouts follow Asahi Linux's apple-isp driver (asahi-wip, copyright 2023 Eileen Yoon and The
//! Asahi Linux Contributors) and m1n1 cf37927d proxyclient/m1n1/fw/isp.
//!
//! With a `services` handle (a broker admin connection) it serves `camera` and `camera/status`
//! (user/camera/PROTOCOL.md). Without one it runs `%sessions=N` sessions (default 1) of `%frames=N` frames
//! (default 4) in `%preset=N`, logging each frame's statistics, never its content, and exits.
//! A `calibration` handle is the sensor's calibration file (aarch64/apple/camera_calibration.py); without it the
//! firmware runs uncalibrated. `%firmware-log=1` copies the firmware's own log lines to the system log.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(target_os = "none")]
extern crate alloc;
#[cfg(target_os = "none")]
mod driver {
    use alloc::{format, string::String, vec::Vec};
    use apple_isp::{
        ACK, BOOTARGS_BYTES, BUFFER_ACK, BUFFER_COMMAND, BUFFER_RENDER, BootArgs, Buffer, CHANNEL_DESCRIPTION_BYTES,
        Channel, ChannelKind, Command, IMX558, IMX558_VERSION, IPC_BYTES, MAGIC_READY, MAGIC_REQUEST, MESSAGE_BYTES,
        META_BYTES, POOL_BUFFERS, POOL_META, POOL_META_CAPTURE, POOL_RENDERED, Preset, SETFILE_BYTES, command,
        decode_buffers, encode_buffers, get16, get32, report_pending, statistics,
    };
    use dross_abi::{dma, io, rights, vm};
    use dross_rt::{Error, Handle, bootstrap::Bootstrap, owned::OwnedHandle, pci::{DmaBuffer, DmaSpace}, println, sys};
    use oscar_camera::{FrameInfo, Mode, server::{Backend, Server}};

    // Coprocessor block offsets (Linux isp-regs.h), each within one of the three pages mapped below.
    const FABRIC: [u64; 4] = [0x738, 0x798, 0x7f8, 0x858];
    const DEBUG_PAGE: u64 = 0x101_0000;
    const EDPRCR: u64 = 0x310;
    const CONTROL_PAGE: u64 = 0x140_0000;
    const CONTROL: u64 = 0x44;
    const STATUS: u64 = 0x48;
    const IRQ_MASKS: u64 = 0xa00;
    const RUN: u32 = 0x10;
    const MBOX_INTERRUPT: u64 = 0;
    const MBOX_ENABLE: u64 = 4;
    const MBOX2_DOORBELL: u64 = 0;
    const MBOX2_ACK: u64 = 0xc;
    const GPIO_CLOCK: u64 = 0x20;
    /// isp_set0..2, isp_fe, isp_set4..12, in the order they are raised.
    const POWER_SETS: usize = 13;
    const COMMAND_MS: u64 = 3_000;
    const FRAME_BUFFERS: usize = 4;
    /// Frame buffers are mapped for the device at fixed addresses above everything the bump allocator
    /// hands out, so each session can map fresh memory there and unmap it when it ends.
    const FRAME_IOVA: u64 = 0x0800_0000;
    const FRAME_SLOT: u64 = 0x0040_0000;

    struct Registers {
        low: u64,
        debug: u64,
        control: u64,
        mbox: u64,
        gpio: u64,
        mbox2: u64,
        power: u64,
    }

    /// Memory mapped for the firmware. `free` buffers are kept for the next session's request of that size.
    struct Surface {
        buffer: DmaBuffer,
        free: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Owner {
        /// Not with the firmware: to be submitted.
        Idle,
        Firmware,
        /// Finished, waiting to be taken.
        Ready,
        Client,
    }
    /// One session's frame buffer: fresh memory, mapped for the device only while the session lasts.
    struct Frame {
        memory: Handle,
        at: u64,
        iova: u64,
        bytes: u64,
        owner: Owner,
        sequence: u64,
        timestamp: u64,
    }

    struct Isp {
        r: Registers,
        space: DmaSpace,
        domain: Handle,
        heap_top: u64,
        platform: u32,
        surfaces: Vec<Surface>,
        ipc: DmaBuffer,
        channels: Vec<(Channel, u64)>,
        command_iova: u64,
        command_at: u64,
        pause: Handle,
        firmware_log: bool,
        log_lines: u32,
        meta: Vec<(u64, bool)>,
        frames: Vec<Frame>,
        failed: Option<String>,
        calibration: Option<Vec<u8>>,
        calibration_iova: u64,
        /// The preset being streamed.
        streaming: Option<Preset>,
        booted: bool,
        identified: bool,
        sequence: u64,
        sessions: u32,
    }

    fn map(boot: &Bootstrap, name: &str, offset: u64, bytes: u64) -> Result<u64, Error> {
        let base = boot.value_u64(&format!("{name}-base")).ok_or(Error::InvalidArgs)?;
        let size = boot.value_u64(&format!("{name}-size")).ok_or(Error::InvalidArgs)?;
        if offset % 4096 != 0 || offset + bytes > size { return Err(Error::InvalidArgs); }
        let memory = sys::mem_physical(boot.handle(name).ok_or(Error::InvalidArgs)?, base + offset, bytes)?;
        sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)
    }

    fn write(at: u64, value: u32) {
        io::write32(at, value);
        io::device_fence();
    }

    impl Isp {
        fn sleep(&self, ms: u64) {
            let _ = sys::notify_wait(self.pause, sys::after_ms(ms));
        }

        /// One PMGR power-state word: request active or off, as Linux's apple_pmgr_ps_set does.
        fn power(&self, index: usize, on: bool) -> bool {
            let at = self.r.power + index as u64 * 8;
            let target = if on { 0xf } else { 0 };
            let word = io::read32(at);
            write(at, word & !(0xf | 3 << 8 | 1 << 28) | target);
            let until = sys::after_ms(50);
            while io::read32(at) >> 4 & 0xf != target {
                if sys::clock() >= until { return false; }
                sys::yield_now();
            }
            true
        }

        fn wait_gpio(&self, index: u64, value: u32, what: &str) -> Result<(), String> {
            let until = sys::after_ms(1_000);
            loop {
                let seen = io::read32(self.r.gpio + index * 4);
                if seen == value { return Ok(()); }
                if sys::clock() >= until { return Err(format!("{what}: GPIO {index} is {seen:#x}, not {value:#x}")); }
                self.sleep(1);
            }
        }

        /// Zeroed memory mapped for the firmware: a buffer of that size left from an earlier session, or new.
        fn allocate(&mut self, bytes: usize) -> Result<DmaBuffer, String> {
            let size = bytes.next_multiple_of(16384);
            if let Some(surface) = self.surfaces.iter_mut().find(|s| s.free && s.buffer.len == size) {
                surface.free = false;
                surface.buffer.slice().fill(0);
                return Ok(surface.buffer.view());
            }
            let buffer = self.space.alloc(bytes).map_err(|e| format!("DMA buffer of {bytes:#x} bytes: {e:?}"))?;
            if buffer.iova + buffer.len as u64 > FRAME_IOVA { return Err(String::from("firmware memory reached the frame buffers")); }
            self.surfaces.push(Surface { buffer: buffer.view(), free: false });
            Ok(buffer)
        }

        /// The CPU address of `bytes` at a device address the firmware named, if it lies in one live buffer.
        fn translate(&self, iova: u64, bytes: usize) -> Option<u64> {
            self.surfaces.iter().map(|s| &s.buffer).chain(core::iter::once(&self.ipc))
                .find(|s| iova >= s.iova && iova - s.iova + bytes as u64 <= s.len as u64)
                .map(|s| s.ptr + (iova - s.iova))
        }

        fn read_message(&self, channel: usize) -> [u64; 3] {
            let (c, at) = &self.channels[channel];
            let slot = (at + c.slot() as u64) as *const u64;
            // SAFETY: the slot lies in the channel's mapped ring; the firmware may write it concurrently.
            unsafe { [slot.read_volatile(), slot.add(1).read_volatile(), slot.add(2).read_volatile()] }
        }

        /// Writes a message with its first word last: that word marks the message valid.
        fn write_message(&self, channel: usize, message: [u64; 3]) {
            let (c, at) = &self.channels[channel];
            let slot = (at + c.slot() as u64) as *mut u64;
            // SAFETY: as in read_message.
            unsafe {
                for word in 1..MESSAGE_BYTES / 8 { slot.add(word).write_volatile(*message.get(word).unwrap_or(&0)); }
                core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
                slot.write_volatile(message[0]);
            }
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            write(self.r.mbox2 + MBOX2_DOORBELL, c.doorbell);
        }

        fn channel(&self, name: &str) -> usize {
            self.channels.iter().position(|(c, _)| c.name.eq_ignore_ascii_case(name)).unwrap()
        }

        /// Answers everything the firmware has asked for: memory, log lines and returned buffers.
        fn service(&mut self) {
            write(self.r.mbox2 + MBOX2_ACK, io::read32(self.r.mbox + MBOX_INTERRUPT));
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
            match self.allocate(request[1] as usize) {
                Ok(buffer) => {
                    if self.sessions <= 1 {
                        let kind = request[2].to_be_bytes();
                        let name = core::str::from_utf8(&kind).unwrap_or("?").trim_start_matches('\0');
                        println!("isp: firmware memory {:#x}+{:#x} for {name}", buffer.iova, buffer.len);
                    }
                    [buffer.iova | ACK, 0, 0]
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
                    println!("isp-fw: {}", String::from_utf8_lossy(text).trim_end());
                }
            }
            [ACK, 0, 0]
        }

        fn returned(&mut self, request: [u64; 3]) -> [u64; 3] {
            let list = self.translate(request[0], request[1] as usize)
                // SAFETY: translated into a mapped buffer of that length.
                .and_then(|at| decode_buffers(unsafe { core::slice::from_raw_parts(at as *const u8, request[1] as usize) }));
            match list {
                Some(buffers) => {
                    let now = sys::clock();
                    for buffer in buffers {
                        let iova = buffer.iovas[0] as u32;
                        if buffer.pool == POOL_META {
                            if let Some(meta) = self.meta.iter_mut().find(|m| m.0 as u32 == iova) { meta.1 = false; }
                        } else if let Some(frame) = self.frames.iter_mut().find(|f| f.iova as u32 == iova && f.owner == Owner::Firmware) {
                            if request[2] == BUFFER_RENDER {
                                self.sequence += 1;
                                (frame.owner, frame.sequence, frame.timestamp) = (Owner::Ready, self.sequence, now);
                            } else {
                                frame.owner = Owner::Idle;
                            }
                        }
                    }
                }
                None => println!("isp: unreadable buffer list {:#x}+{:#x}", request[0], request[1]),
            }
            [request[0] | ACK, 0, BUFFER_ACK]
        }

        /// Sends on a command channel and waits for the firmware to acknowledge the slot.
        fn send(&mut self, channel: usize, request: [u64; 3], what: &str) -> Result<[u64; 3], String> {
            self.write_message(channel, request);
            let until = sys::after_ms(COMMAND_MS);
            loop {
                self.service();
                if let Some(line) = self.failed.take() { return Err(line); }
                let reply = self.read_message(channel);
                if reply[0] == request[0] | ACK {
                    self.channels[channel].0.advance();
                    return Ok(reply);
                }
                if sys::clock() >= until {
                    return Err(format!("{what}: no reply to [{:#x}, {:#x}, {:#x}]; slot holds [{:#x}, {:#x}, {:#x}]",
                        request[0], request[1], request[2], reply[0], reply[1], reply[2]));
                }
                self.sleep(1);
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
                println!("isp: {what} answered [{:#x}, {:#x}]", answer[1], answer[2]);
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
                buffers.push(Buffer { pool: POOL_RENDERED, planes: 2, iovas: [frame.iova, frame.iova + preset.luma_bytes() as u64, 0, 0] });
                frame.owner = Owner::Firmware;
            }
            if buffers.is_empty() { return Ok(()); }
            // SAFETY: the command area has room for the pool's sixteen metadata buffers and the frame buffers.
            let area = unsafe { core::slice::from_raw_parts_mut(self.command_at as *mut u8, 0x800) };
            let bytes = encode_buffers(&buffers, area).ok_or("buffer list too long")?;
            let channel = self.channel("BUF_H2T");
            self.send(channel, [self.command_iova, bytes, BUFFER_COMMAND], "buffer submission").map(|_| ())
        }

        fn power_on(&self) -> Result<(), String> {
            for index in 0..POWER_SETS {
                if !self.power(index, true) {
                    return Err(format!("ISP power domain {index} stayed at {:#x}", io::read32(self.r.power + index as u64 * 8)));
                }
            }
            Ok(())
        }

        fn power_off(&self) -> bool {
            (0..POWER_SETS).rev().fold(true, |ok, index| self.power(index, false) && ok)
        }

        /// Linux's isp_reset_coproc: the coprocessor must be idle in WFI before it is started.
        fn reset(&self) -> Result<(), String> {
            write(self.r.debug + EDPRCR, 2);
            for offset in FABRIC { write(self.r.low + offset, 0x00ff_00ff); }
            for index in 0..6 { write(self.r.control + IRQ_MASKS + index * 4, u32::MAX); }
            for offset in [0x818, 0x81c] {
                for _ in 0..128 {
                    if io::read32(self.r.low + offset) == 0 { break; }
                }
            }
            let until = sys::after_ms(1_000);
            loop {
                let status = io::read32(self.r.control + STATUS);
                if status & 3 != 0 { return Ok(()); }
                if sys::clock() >= until { return Err(format!("coprocessor not in WFI: status {status:#x}")); }
                self.sleep(1);
            }
        }

        fn boot(&mut self) -> Result<(), String> {
            let verbose = self.sessions <= 1;
            write(self.r.gpio + GPIO_CLOCK, 1);
            self.reset()?;
            for index in 0..8 { write(self.r.gpio + index * 4, 0); }
            write(self.r.mbox + MBOX_ENABLE, 0);
            write(self.r.control + CONTROL, 0);
            write(self.r.control + CONTROL, RUN);
            self.booted = true;
            self.wait_gpio(7, MAGIC_READY, "firmware start")?;
            let base = self.r.gpio;
            let gpio = move |index: u64| io::read32(base + index * 4);
            let (count, offset, extra_bytes) = (gpio(0) as usize, gpio(1) as u64, gpio(3) as usize);
            if verbose { println!("isp: firmware started: {count} channels, arguments at +{offset:#x}, wants {extra_bytes:#x} bytes"); }
            if count == 0 || count > 16 || offset as usize + 0x40 + BOOTARGS_BYTES + 0x40 + 0x800 > IPC_BYTES
                || extra_bytes == 0 || extra_bytes > 96 << 20 {
                return Err(String::from("unexpected firmware boot parameters"));
            }
            let ipc = self.ipc.view();
            ipc.slice().fill(0);
            let extra = self.allocate(extra_bytes)?;
            let at = ipc.iova + offset + 0x40;
            let arguments = BootArgs { ipc_iova: ipc.iova, ipc_bytes: ipc.len as u32, shared_base: self.heap_top,
                extra_iova: extra.iova, extra_bytes: extra.len as u64, platform: self.platform, at }.encode();
            ipc.slice()[(offset + 0x40) as usize..][..BOOTARGS_BYTES].copy_from_slice(&arguments);
            self.command_iova = at + BOOTARGS_BYTES as u64 + 0x40;
            self.command_at = ipc.ptr + (self.command_iova - ipc.iova);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            write(self.r.gpio, at as u32);
            write(self.r.gpio + 4, (at >> 32) as u32);
            write(self.r.gpio + 7 * 4, MAGIC_REQUEST);
            self.wait_gpio(7, MAGIC_READY, "firmware arguments")?;
            let table = gpio(0) as u64 | (gpio(1) as u64) << 32;
            let at = self.translate(table, count * CHANNEL_DESCRIPTION_BYTES)
                .ok_or_else(|| format!("channel table at {table:#x} is outside the IPC buffer"))?;
            for index in 0..count {
                // SAFETY: translated into the IPC buffer for the whole table.
                let entry = unsafe { core::slice::from_raw_parts((at as usize + index * CHANNEL_DESCRIPTION_BYTES) as *const u8, CHANNEL_DESCRIPTION_BYTES) };
                let channel = Channel::parse(entry).ok_or_else(|| format!("channel {index}: unreadable description"))?;
                let ring = self.translate(channel.iova, channel.bytes())
                    .ok_or_else(|| format!("channel {}: ring at {:#x} is outside the IPC buffer", channel.name, channel.iova))?;
                if verbose {
                    println!("isp: channel {} {:?}, {} slots at {:#x}, doorbell {:#x}", channel.name, channel.kind,
                        channel.slots, channel.iova, channel.doorbell);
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
            write(self.r.gpio + 3 * 4, MAGIC_READY);
            self.wait_gpio(3, 0, "firmware channels")?;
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
                println!("isp: {channels} sensor channels, timestamp frequency {}; sensor {version:#x}, module {serial}, {presets} configurations",
                    get32(&config, 8));
                for preset in 0..presets.min(16) {
                    let c = self.command(command::camera_config_get(0, preset))?;
                    println!("isp: configuration {preset}: sensor {}x{}, output {}x{}", get16(&c, 0x10), get16(&c, 0x12),
                        get16(&c, 0x14), get16(&c, 0x16));
                }
            }
            if version != IMX558_VERSION { return Err(format!("sensor {version:#x} is not the IMX558 this driver configures")); }
            self.identified = true;
            Ok(())
        }

        fn configure(&mut self, preset: &Preset) -> Result<(), String> {
            let (x, y, width, height) = preset.crop;
            self.command(command::flicker_sensor_set(0))?;
            if let Some(file) = self.calibration.as_ref().filter(|_| self.calibration_iova == 0).cloned() {
                let buffer = self.space.alloc(SETFILE_BYTES).map_err(|e| format!("calibration buffer: {e:?}"))?;
                buffer.slice()[..file.len()].copy_from_slice(&file);
                self.calibration_iova = buffer.iova;
            }
            if let Some(bytes) = self.calibration.as_ref().map(|file| file.len() as u32) {
                self.command(command::set_file_load(0, self.calibration_iova, bytes))?;
            }
            let steps = [
                command::sbs_enable(0, true), command::camera_config_select(0, preset.config),
                command::buffer_recycle_mode_set(0, 1), command::buffer_recycle_start(0), command::crop_set(0, x, y, width, height),
                command::output_config_set(0, preset.width, preset.height, preset.stride()), command::preview_stream_set(0, 1),
                command::cnr_start(0), command::mbnr_enable(0), command::ae_scene_metering_config_set(0),
                command::ae_metering_mode_set(0, 3), command::ae_stability_set(0, 32), command::ae_stability_to_stable_set(0, 20),
                command::sif_pixel_format_set(0), command::ae_frame_rate_max_set(0, 7680), command::ae_frame_rate_min_set(0, 3840),
                command::temporal_filter_start(0, 1), command::motion_history_start(0), command::temporal_filter_enable(0),
                command::buffer_pool_config_set(0, POOL_META as u16), command::buffer_pool_config_set(0, POOL_META_CAPTURE as u16),
            ];
            for step in steps { self.command(step)?; }
            Ok(())
        }

        /// Fresh, zeroed frame memory, mapped for the device at the session's fixed addresses.
        fn map_frames(&mut self, preset: &Preset) -> Result<(), String> {
            let bytes = (preset.frame_bytes() as u64).next_multiple_of(16384);
            if bytes > FRAME_SLOT { return Err(String::from("frame larger than its device-address slot")); }
            for index in 0..FRAME_BUFFERS {
                let iova = FRAME_IOVA + index as u64 * FRAME_SLOT;
                let memory = sys::mem_create(bytes, vm::CONTIGUOUS).map_err(|e| format!("frame memory: {e:?}"))?;
                let mapped = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)
                    .and_then(|at| sys::dma_map(self.domain, memory, 0, bytes, iova, dma::READ | dma::WRITE).map(|()| at).inspect_err(|_| { let _ = sys::vm_unmap(at, bytes); }));
                match mapped {
                    Ok(at) => self.frames.push(Frame { memory, at, iova, bytes, owner: Owner::Idle, sequence: 0, timestamp: 0 }),
                    Err(error) => {
                        let _ = sys::close(memory);
                        return Err(format!("frame buffer {index}: {error:?}"));
                    }
                }
            }
            Ok(())
        }

        /// Takes the session's frame memory away from the device. Only after the coprocessor has stopped.
        fn unmap_frames(&mut self) -> bool {
            let mut clean = true;
            for frame in self.frames.drain(..) {
                clean &= sys::dma_unmap(self.domain, frame.iova, frame.bytes).is_ok();
                let _ = sys::vm_unmap(frame.at, frame.bytes);
                let _ = sys::close(frame.memory);
            }
            clean
        }

        /// Turns the camera on and starts the sensor channel.
        fn session_start(&mut self, preset: &Preset) -> Result<(), String> {
            let started = sys::clock();
            self.sessions += 1;
            self.sequence = 0;
            self.power_on()?;
            self.boot()?;
            let booted = sys::clock();
            self.identify()?;
            if self.meta.is_empty() {
                for _ in 0..POOL_BUFFERS {
                    let iova = self.space.alloc(META_BYTES as usize).map_err(|e| format!("metadata buffer: {e:?}"))?.iova;
                    self.meta.push((iova, false));
                }
            }
            self.map_frames(preset)?;
            self.configure(preset)?;
            self.submit(preset)?;
            self.command(command::channel_start(0))?;
            self.streaming = Some(*preset);
            println!("isp: session {}: streaming {}x{}; firmware up in {} ms, sensor started after {} ms{}", self.sessions,
                preset.width, preset.height, (booted - started) / 1_000_000, (sys::clock() - started) / 1_000_000,
                if self.calibration.is_some() { ", calibrated" } else { ", uncalibrated" });
            Ok(())
        }

        /// Answers the firmware and gives it back every buffer nobody holds. Keeps only the newest finished frame.
        fn pump(&mut self) -> Result<(), String> {
            let Some(preset) = self.streaming else { return Ok(()) };
            self.service();
            if let Some(line) = self.failed.take() { return Err(line); }
            let newest = self.frames.iter().filter(|f| f.owner == Owner::Ready).map(|f| f.sequence).max();
            for frame in self.frames.iter_mut().filter(|f| f.owner == Owner::Ready && Some(f.sequence) != newest) {
                frame.owner = Owner::Idle;
            }
            self.submit(&preset)
        }

        /// Stops the sensor, suspends the firmware, stops the coprocessor, turns the ISP's power domains off
        /// and unmaps the session's frame memory.
        fn session_stop(&mut self) -> Result<(), String> {
            let mut result = Ok(());
            if self.streaming.take().is_some() {
                result = self.command(command::channel_stop(0)).and_then(|_| self.command(command::buffer_return(0))).map(|_| ());
            }
            if self.booted && !self.channels.is_empty() {
                write(self.r.gpio, MAGIC_REQUEST);
                let suspended = self.command(command::suspend()).map(|_| ())
                    .and_then(|()| self.wait_gpio(0, MAGIC_READY, "firmware suspend"));
                result = result.and(suspended);
            }
            write(self.r.mbox + MBOX_ENABLE, 0);
            write(self.r.control + CONTROL, 0);
            let running = io::read32(self.r.control + CONTROL) & RUN != 0;
            let off = self.power_off();
            self.booted = false;
            self.channels.clear();
            for meta in &mut self.meta { meta.1 = false; }
            for surface in &mut self.surfaces { surface.free = true; }
            // A coprocessor that may still run keeps its frame memory: nothing else may reuse those pages.
            let unmapped = if running { self.frames.clear(); false } else { self.unmap_frames() };
            match result {
                Ok(()) if running => Err(String::from("coprocessor still running")),
                Ok(()) if !off => Err(String::from("an ISP power domain stayed on")),
                Ok(()) if !unmapped => Err(String::from("frame memory stayed mapped for the device")),
                other => other,
            }
        }
    }

    impl Backend for Isp {
        fn modes(&self) -> Vec<Mode> {
            IMX558.iter().map(|p| Mode::nv12(p.width, p.height, p.stride(), 30_000)).collect()
        }
        fn start(&mut self, mode: usize) -> oscar_camera::Result<Vec<Handle>> {
            let preset = *IMX558.get(mode).ok_or(oscar_camera::Error::Malformed)?;
            if self.streaming.is_some() { return Err(oscar_camera::Error::BadState); }
            let shared = self.session_start(&preset).and_then(|()| {
                let mut shared = Vec::new();
                for frame in &self.frames {
                    match sys::dup(frame.memory, rights::READ | rights::MAP | rights::TRANSFER) {
                        Ok(copy) => shared.push(copy),
                        Err(error) => {
                            for handle in shared { let _ = sys::close(handle); }
                            return Err(format!("sharing a frame buffer: {error:?}"));
                        }
                    }
                }
                Ok(shared)
            });
            shared.map_err(|line| {
                println!("isp: session {} did not start: {line}", self.sessions);
                if let Err(line) = self.session_stop() { println!("isp: camera off: {line}"); }
                oscar_camera::Error::Unavailable
            })
        }
        fn take(&mut self) -> Option<FrameInfo> {
            let (index, frame) = self.frames.iter_mut().enumerate().filter(|(_, f)| f.owner == Owner::Ready).max_by_key(|(_, f)| f.sequence)?;
            frame.owner = Owner::Client;
            Some(FrameInfo { buffer: index as u32, sequence: frame.sequence, timestamp: frame.timestamp })
        }
        fn release(&mut self, buffer: u32) {
            if let Some(frame) = self.frames.get_mut(buffer as usize).filter(|f| f.owner == Owner::Client) { frame.owner = Owner::Idle; }
        }
        fn stop(&mut self) {
            let (session, frames) = (self.sessions, self.sequence);
            match self.session_stop() {
                Ok(()) => println!("isp: session {session}: {frames} frames captured; camera off"),
                Err(line) => println!("isp: session {session}: {frames} frames captured; camera off with an error: {line}"),
            }
        }
    }

    /// One session without a client: `count` frames, their statistics logged.
    fn capture(isp: &mut Isp, mode: usize, count: usize) -> Result<String, String> {
        let preset = IMX558[mode];
        let started = sys::clock();
        isp.start(mode).map_err(|_| String::from("the camera did not start"))?.into_iter().for_each(|handle| { let _ = sys::close(handle); });
        let (mut seen, mut first, mut last) = (0, 0, 0);
        let until = sys::after_ms(5_000 + count as u64 * 100);
        let result = loop {
            if let Err(line) = isp.pump() { break Err(line); }
            if let Some(info) = isp.take() {
                seen += 1;
                if seen == 1 { first = info.timestamp; }
                let since = (info.timestamp - if seen == 1 { started } else { last }) / 1_000;
                last = info.timestamp;
                let frame = &isp.frames[info.buffer as usize];
                // SAFETY: the session's own mapping of the whole frame; the firmware does not hold this buffer.
                let pixels = unsafe { core::slice::from_raw_parts(frame.at as *const u8, preset.frame_bytes()) };
                let s = statistics(pixels, &preset, 4).unwrap();
                if seen <= 12 || seen == count {
                    println!("isp: frame {seen}: sequence {}, +{since} us, luma mean {} min {} max {} levels {} step {}.{:02}, Cb {} Cr {}",
                        info.sequence, s.luma_mean, s.luma_min, s.luma_max, s.luma_levels, s.luma_step / 100, s.luma_step % 100, s.cb_mean, s.cr_mean);
                }
                isp.release(info.buffer);
                if seen >= count {
                    let rate = if seen > 1 { (seen as u64 - 1) * 1_000_000_000_000 / (last - first).max(1) } else { 0 };
                    break Ok(format!("{seen} frames of {}x{}, first after {} ms, {}.{:03} frames/s taken", preset.width, preset.height,
                        (first - started) / 1_000_000, rate / 1000, rate % 1000));
                }
            }
            if sys::clock() >= until { break Err(format!("{seen} of {count} frames before the deadline")); }
            isp.sleep(1);
        };
        isp.stop();
        result
    }

    fn run(boot: &Bootstrap) -> (i32, String) {
        let fail = |what: &str, error: Error| (1, format!("isp: {what}: {error:?}"));
        let (Some(authority), Some(device), Some(heap_top)) = (boot.handle("dma"), boot.value_u64("device"), boot.value_u64("heap-top")) else {
            return (1, String::from("isp: no DMA group or firmware memory from the kernel"));
        };
        let words = |name: &str| boot.value_u64(name).unwrap_or(u64::MAX);
        let mode = boot.value_u64("preset").unwrap_or(0) as usize;
        if mode >= IMX558.len() { return (1, String::from("isp: no such preset")); }
        // The sensor's calibration: big-endian magic 0x19210106 for the IMX558's first revision.
        let calibration = boot.handle("calibration").and_then(|handle| {
            let size = sys::mem_size(handle).ok().filter(|&size| (32..=SETFILE_BYTES as u64).contains(&size))?;
            let at = sys::vm_map(handle, 0, size.next_multiple_of(4096), 0, vm::READ).ok()?;
            // SAFETY: mapped just above for at least `size` bytes.
            let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
            (bytes[..4] == 0x1921_0106u32.to_be_bytes()).then_some(bytes)
        });
        if calibration.is_none() { println!("isp: no calibration file; the sensor runs uncalibrated"); }
        // Taking the group raises isp_sys and maps the firmware: the registers below need that power.
        let mut space = match DmaSpace::platform_at(authority, device, 16384, heap_top) {
            Ok(space) => space,
            Err(error) => return fail("DMA group", error),
        };
        let mapped = (map(boot, "coproc", 0, 0x4000), map(boot, "coproc", DEBUG_PAGE, 0x1000), map(boot, "coproc", CONTROL_PAGE, 0x1000),
            map(boot, "words", 0, 0x4000), map(boot, "power", 0, 0x1000));
        let (Ok(low), Ok(debug), Ok(control), Ok(page), Ok(power)) = mapped else {
            return (1, String::from("isp: missing register grants"));
        };
        let r = Registers { low, debug, control, mbox: page + words("mbox"), gpio: page + words("gpio"), mbox2: page + words("mbox2"), power };
        let pause = match sys::notify_create() {
            Ok(pause) => pause,
            Err(error) => return fail("notification", error),
        };
        if io::read32(r.control + CONTROL) & RUN != 0 {
            return (1, String::from("isp: coprocessor already running; refusing to take it over"));
        }
        // The IPC buffer is the first allocation, so it sits at the top of the firmware's own heap. It also
        // carries the domain handle the frame buffers are mapped through.
        let ipc = match space.alloc(IPC_BYTES) {
            Ok(ipc) if ipc.iova == heap_top => ipc,
            Ok(ipc) => return (1, format!("isp: IPC buffer at {:#x}, not the heap top {heap_top:#x}", ipc.iova)),
            Err(error) => return fail("IPC buffer", error),
        };
        let mut isp = Isp { r, space, domain: ipc.domain, heap_top, platform: boot.value_u64("platform").unwrap_or(0) as u32,
            surfaces: Vec::new(), ipc, channels: Vec::new(), command_iova: 0, command_at: 0, pause,
            firmware_log: boot.value("firmware-log") == Some("1"), log_lines: 0, meta: Vec::new(), frames: Vec::new(),
            failed: None, calibration, calibration_iova: 0, streaming: None, booted: false, identified: false, sequence: 0, sessions: 0 };
        let Some(services) = boot.handle("services") else {
            let count = boot.value_u64("frames").unwrap_or(4).clamp(1, 600) as usize;
            let mut lines = Vec::new();
            let mut code = 0;
            for _ in 0..boot.value_u64("sessions").unwrap_or(1).clamp(1, 16) {
                match capture(&mut isp, mode, count) {
                    Ok(line) => lines.push(line),
                    Err(line) => { code = 1; lines.push(line); break; }
                }
            }
            return (code, format!("isp: {}", lines.join("; ")));
        };
        // SAFETY: the bootstrap's handle, used only here.
        let mut server = match Server::register(unsafe { OwnedHandle::from_raw(services) }) {
            Ok(server) => server,
            Err(error) => return (1, format!("isp: could not register the camera service: {error:?}")),
        };
        println!("isp: camera service ready; the camera is off until a client starts it");
        loop {
            server.poll(&mut isp);
            if isp.streaming.is_some() {
                if let Err(line) = isp.pump() {
                    // The firmware stopped answering: turn the camera off and say so to the client and the indicator.
                    println!("isp: session {} failed: {line}", isp.sessions);
                    isp.stop();
                    server.stopped();
                }
            }
            isp.sleep(if isp.streaming.is_some() { 1 } else { 20 });
        }
    }

    pub fn main(handle: Handle) -> i32 {
        let boot = Bootstrap::read(handle).expect("apple-isp bootstrap");
        let (code, line) = run(&boot);
        println!("{line}");
        code
    }
}

#[cfg(target_os = "none")]
dross_rt::main!(driver::main);
