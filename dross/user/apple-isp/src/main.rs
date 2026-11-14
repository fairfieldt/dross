// SPDX-License-Identifier: GPL-2.0-only
//! apple-isp: the M2 Air's built-in camera, behind its ISP coprocessor.
//!
//! iBoot loads the ISP firmware and m1n1 reserves its heap. The camera is off until a client starts it. A
//! session takes the DMA group (the kernel raises isp_sys and maps the firmware in the ISP's DARTs), raises
//! the ISP's own power domains, boots the firmware through its three GPIO handshakes, answers its memory
//! requests, configures the sensor and exchanges frame buffers. Ending a session stops the sensor channel,
//! suspends the firmware, stops the coprocessor, turns the domains off and gives the group back, so the kernel
//! turns isp_sys off: like Linux, every session starts from a power-cycled ISP. The frame buffers a client was
//! given are unmapped from the device, so nothing writes them afterwards.
//! Sequence and layouts follow Asahi Linux's apple-isp driver (asahi-wip, copyright 2023 Eileen Yoon and The
//! Asahi Linux Contributors) and m1n1 cf37927d proxyclient/m1n1/fw/isp.
//!
//! With a `services` handle (a broker admin connection) it serves `camera` and `camera/status`
//! (user/camera/PROTOCOL.md) until init, running it as a `service`, asks it to stop. Without one it runs
//! `%sessions=N` sessions (default 1) of `%frames=N` frames (default 4) in `%preset=N`, logging each frame's
//! statistics, never its content, and exits.
//! A `calibration` handle is the sensor's calibration file (aarch64/apple/camera_calibration.py); without it the
//! firmware runs uncalibrated. `%firmware-log=1` copies the firmware's own log lines to the system log.
//! `%delay-ms=N` waits that long before touching the hardware.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(target_os = "none")]
extern crate alloc;
#[cfg(target_os = "none")]
mod driver {
    use alloc::{format, string::String, vec::Vec};
    use apple_isp::{IMX558, SETFILE_BYTES, engine::{Block, Engine, Hw, Memory}, statistics};
    use dross_abi::{dma, io, rights, vm};
    use dross_rt::{Error, Handle, bootstrap::Bootstrap, owned::OwnedHandle, pci::{DmaSpace, IrqEvent}, println, sys};
    use oscar_camera::{FrameInfo, Mode, server::{Backend, Server}};

    const DEBUG_PAGE: u64 = 0x101_0000;
    /// The service loop's notification bits: a client or init, and the ISP's mailbox.
    const EVENT_CLIENT: u64 = 1;
    const EVENT_ISP: u64 = 2;
    const CONTROL_PAGE: u64 = 0x140_0000;
    /// Frame buffers are mapped for the device at fixed addresses above everything the bump allocator
    /// hands out, so each session can map fresh memory there and unmap it when it ends.
    const FRAME_IOVA: u64 = 0x8000_0000;
    const FRAME_SLOT: u64 = 0x0040_0000;

    /// One session's frame buffer: fresh memory, mapped for the device only while the session lasts.
    struct FrameMemory {
        memory: Handle,
        at: u64,
        iova: u64,
        bytes: u64,
    }

    /// The real ISP: its register pages, its DMA group and this program's clock.
    struct Machine {
        /// Where each `Block` is mapped, in the enum's order.
        blocks: [u64; 7],
        /// What taking the DMA group needs: the kernel's grant, the device and the firmware heap's top.
        group: (Handle, u64, u64),
        /// Taken for a session only.
        space: Option<DmaSpace>,
        /// The group's domain while it is taken.
        domain: Handle,
        pause: Handle,
        frames: Vec<FrameMemory>,
    }

    impl Hw for Machine {
        fn read(&mut self, block: Block, offset: u64) -> u32 {
            io::read32(self.blocks[block as usize] + offset)
        }
        fn write(&mut self, block: Block, offset: u64, value: u32) {
            io::write32(self.blocks[block as usize] + offset, value);
            io::device_fence();
        }
        fn clock(&mut self) -> u64 {
            sys::clock()
        }
        fn sleep(&mut self, ms: u64) {
            let _ = sys::notify_wait(self.pause, sys::after_ms(ms));
        }
        fn log(&mut self, line: &str) {
            println!("isp: {line}");
        }
        fn open(&mut self) -> Result<(), String> {
            if self.space.is_some() { return Err(String::from("DMA group already taken")); }
            let (authority, device, heap_top) = self.group;
            let mut space = DmaSpace::platform_at(authority, device, 16384, heap_top).map_err(|error| format!("DMA group: {error:?}"))?;
            space.set_group(1);
            self.domain = space.domain();
            self.space = Some(space);
            Ok(())
        }
        fn close(&mut self) -> bool {
            let Some(mut space) = self.space.take() else { return true };
            // SAFETY: the engine calls this with the coprocessor stopped and its domains off; it forgets every buffer.
            let freed = unsafe { space.free_group(1) }.is_ok();
            let closed = sys::close(space.domain()).is_ok();
            self.domain = Handle(0);
            freed && closed
        }
        fn allocate(&mut self, bytes: usize) -> Result<Memory, String> {
            let space = self.space.as_mut().ok_or("no DMA group")?;
            let buffer = space.alloc(bytes).map_err(|e| format!("DMA buffer of {bytes:#x} bytes: {e:?}"))?;
            if buffer.iova + buffer.len as u64 > FRAME_IOVA { return Err(String::from("firmware memory reached the frame buffers")); }
            Ok(Memory { iova: buffer.iova, at: buffer.ptr, len: buffer.len })
        }
        fn map_frames(&mut self, bytes: usize, count: usize) -> Result<Vec<Memory>, String> {
            let bytes = (bytes as u64).next_multiple_of(16384);
            if bytes > FRAME_SLOT || !self.frames.is_empty() || self.domain.0 == 0 { return Err(String::from("frame buffers cannot be mapped")); }
            for index in 0..count {
                let iova = FRAME_IOVA + index as u64 * FRAME_SLOT;
                let memory = sys::mem_create(bytes, vm::CONTIGUOUS).map_err(|e| format!("frame memory: {e:?}"))?;
                let mapped = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)
                    .and_then(|at| sys::dma_map(self.domain, memory, 0, bytes, iova, dma::READ | dma::WRITE).map(|()| at).inspect_err(|_| { let _ = sys::vm_unmap(at, bytes); }));
                match mapped {
                    Ok(at) => self.frames.push(FrameMemory { memory, at, iova, bytes }),
                    Err(error) => {
                        let _ = sys::close(memory);
                        return Err(format!("frame buffer {index}: {error:?}"));
                    }
                }
            }
            Ok(self.frames.iter().map(|f| Memory { iova: f.iova, at: f.at, len: f.bytes as usize }).collect())
        }
        fn unmap_frames(&mut self) -> bool {
            let mut clean = true;
            for frame in self.frames.drain(..) {
                clean &= sys::dma_unmap(self.domain, frame.iova, frame.bytes).is_ok();
                let _ = sys::vm_unmap(frame.at, frame.bytes);
                let _ = sys::close(frame.memory);
            }
            clean
        }
    }

    struct Camera(Engine<Machine>);

    impl Backend for Camera {
        fn modes(&self) -> Vec<Mode> {
            IMX558.iter().map(|p| Mode::nv12(p.width, p.height, p.stride(), 30_000)).collect()
        }
        fn start(&mut self, mode: usize) -> oscar_camera::Result<Vec<Handle>> {
            let preset = *IMX558.get(mode).ok_or(oscar_camera::Error::Malformed)?;
            if self.0.streaming.is_some() { return Err(oscar_camera::Error::BadState); }
            let shared = self.0.session_start(&preset).and_then(|()| {
                let mut shared = Vec::new();
                for frame in &self.0.hw.frames {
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
                println!("isp: session {} did not start: {line}", self.0.sessions);
                if let Err(line) = self.0.session_stop() { println!("isp: camera off: {line}"); }
                oscar_camera::Error::Unavailable
            })
        }
        fn take(&mut self) -> Option<FrameInfo> {
            let index = self.0.take()?;
            let frame = &self.0.frames[index];
            Some(FrameInfo { buffer: index as u32, sequence: frame.sequence, timestamp: frame.timestamp })
        }
        fn release(&mut self, buffer: u32) {
            self.0.release(buffer as usize);
        }
        fn stop(&mut self) {
            let (session, frames) = (self.0.sessions, self.0.sequence);
            match self.0.session_stop() {
                Ok(()) => println!("isp: session {session}: {frames} frames captured; camera off"),
                Err(line) => println!("isp: session {session}: {frames} frames captured; camera off with an error: {line}"),
            }
        }
    }

    /// One session without a client: `count` frames, their statistics logged.
    fn capture(camera: &mut Camera, mode: usize, count: usize) -> Result<String, String> {
        let preset = IMX558[mode];
        let started = sys::clock();
        camera.start(mode).map_err(|_| String::from("the camera did not start"))?.into_iter().for_each(|handle| { let _ = sys::close(handle); });
        let (mut seen, mut first, mut last) = (0, 0, 0);
        let until = sys::after_ms(5_000 + count as u64 * 100);
        let result = loop {
            if let Err(line) = camera.0.pump() { break Err(line); }
            if let Some(info) = camera.take() {
                seen += 1;
                if seen == 1 { first = info.timestamp; }
                let since = (info.timestamp - if seen == 1 { started } else { last }) / 1_000;
                last = info.timestamp;
                let at = camera.0.frames[info.buffer as usize].memory.at;
                // SAFETY: the session's own mapping of the whole frame; the firmware does not hold this buffer.
                let pixels = unsafe { core::slice::from_raw_parts(at as *const u8, preset.frame_bytes()) };
                let s = statistics(pixels, &preset, 4).unwrap();
                if seen <= 12 || seen == count {
                    println!("isp: frame {seen}: sequence {}, +{since} us, luma mean {} min {} max {} levels {} step {}.{:02}, Cb {} Cr {}",
                        info.sequence, s.luma_mean, s.luma_min, s.luma_max, s.luma_levels, s.luma_step / 100, s.luma_step % 100, s.cb_mean, s.cr_mean);
                }
                camera.release(info.buffer);
                if seen >= count {
                    let rate = if seen > 1 { (seen as u64 - 1) * 1_000_000_000_000 / (last - first).max(1) } else { 0 };
                    break Ok(format!("{seen} frames of {}x{}, first after {} ms, {}.{:03} frames/s taken", preset.width, preset.height,
                        (first - started) / 1_000_000, rate / 1000, rate % 1000));
                }
            }
            if sys::clock() >= until { break Err(format!("{seen} of {count} frames before the deadline")); }
            camera.0.hw.sleep(1);
        };
        camera.stop();
        result
    }

    fn map(boot: &Bootstrap, name: &str, offset: u64, bytes: u64) -> Result<u64, Error> {
        let base = boot.value_u64(&format!("{name}-base")).ok_or(Error::InvalidArgs)?;
        let size = boot.value_u64(&format!("{name}-size")).ok_or(Error::InvalidArgs)?;
        if offset % 4096 != 0 || offset + bytes > size { return Err(Error::InvalidArgs); }
        let memory = sys::mem_physical(boot.handle(name).ok_or(Error::InvalidArgs)?, base + offset, bytes)?;
        sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)
    }

    fn run(boot: &Bootstrap) -> (i32, String) {
        let (Some(authority), Some(device), Some(heap_top)) = (boot.handle("dma"), boot.value_u64("device"), boot.value_u64("heap-top")) else {
            return (1, String::from("isp: no DMA group or firmware memory from the kernel"));
        };
        let words = |name: &str| boot.value_u64(name).filter(|&offset| offset < 0x4000 - 0x100);
        let mode = boot.value_u64("preset").unwrap_or(0) as usize;
        if mode >= IMX558.len() { return (1, String::from("isp: no such preset")); }
        // The sensor's calibration: big-endian magic 0x19210106 for the IMX558's first revision.
        let mut calibration = boot.handle("calibration").and_then(|handle| {
            let size = sys::mem_size(handle).ok().filter(|&size| (32..=SETFILE_BYTES as u64).contains(&size))?;
            let at = sys::vm_map(handle, 0, size.next_multiple_of(4096), 0, vm::READ).ok()?;
            // SAFETY: mapped just above for at least `size` bytes.
            let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
            (bytes[..4] == 0x1921_0106u32.to_be_bytes()).then_some(bytes)
        });
        if calibration.is_none() { println!("isp: no calibration file; the sensor runs uncalibrated"); }
        let platform = boot.value_u64("platform").unwrap_or(0) as u32;
        let firmware_log = boot.value("firmware-log") == Some("1");
        // Nothing touches the ISP until a session is wanted: a session takes the DART group, which raises
        // isp_sys, maps the firmware and makes the ISP's registers reachable. A machine that never uses the
        // camera never powers it.
        let mut open = move || -> Result<Camera, String> {
            let mapped = (map(boot, "coproc", 0, 0x4000), map(boot, "coproc", DEBUG_PAGE, 0x1000), map(boot, "coproc", CONTROL_PAGE, 0x1000),
                map(boot, "words", 0, 0x4000), map(boot, "power", 0, 0x1000));
            let (Ok(low), Ok(debug), Ok(control), Ok(page), Ok(power)) = mapped else { return Err(String::from("missing register grants")) };
            let (Some(mbox), Some(gpio), Some(mbox2)) = (words("mbox"), words("gpio"), words("mbox2")) else {
                return Err(String::from("missing mailbox and GPIO offsets"));
            };
            let pause = sys::notify_create().map_err(|error| format!("notification: {error:?}"))?;
            // In `Block`'s order: Low, Debug, Control, Mbox, Gpio, Mbox2, Power.
            let machine = Machine { blocks: [low, debug, control, page + mbox, page + gpio, page + mbox2, power],
                group: (authority, device, heap_top), space: None, domain: Handle(0), pause, frames: Vec::new() };
            let mut engine = Engine::new(machine, heap_top, platform, calibration.take());
            engine.firmware_log = firmware_log;
            Ok(Camera(engine))
        };
        let Some(services) = boot.handle("services") else {
            // For tests: leave the hardware alone for a while, so a log taken before then shows the machine without the camera.
            if let Some(ms) = boot.value_u64("delay-ms") { dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms.min(600_000))); }
            let mut camera = match open() {
                Ok(camera) => camera,
                Err(line) => return (1, format!("isp: {line}")),
            };
            let count = boot.value_u64("frames").unwrap_or(4).clamp(1, 600) as usize;
            let mut lines = Vec::new();
            let mut code = 0;
            for _ in 0..boot.value_u64("sessions").unwrap_or(1).clamp(1, 16) {
                match capture(&mut camera, mode, count) {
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
        println!("isp: camera service ready; the ISP stays unpowered until a client starts the camera");
        let service = dross_rt::service::Service::from(boot);
        // One notification for everything this loop waits on: a client's request or offer, init's stop, and the ISP's
        // mailbox interrupt. Without the interrupt (an older graph) it polls the firmware every millisecond.
        let events = sys::notify_create().expect("notification");
        if let Err(error) = server.bind(events, EVENT_CLIENT) {
            return (1, format!("isp: could not watch the camera service: {error:?}"));
        }
        if let Some(stop) = service.stop_channel() { let _ = sys::channel_bind(stop, events, EVENT_CLIENT); }
        let irq = match (boot.handle("irq"), boot.value_u64("irq")) {
            (Some(resource), Some(source)) => match IrqEvent::wired(resource, source as u32, events, EVENT_ISP, 0) {
                Ok(irq) => Some(irq),
                Err(error) => return (1, format!("isp: the ISP's interrupt: {error:?}")),
            },
            _ => None,
        };
        let mut lazy = Lazy { camera: None, open: &mut open, controls: apple_isp::Controls::default() };
        loop {
            if service.stop_requested() {
                // init is replacing this program (DRIVER-RESTART.md): leave the camera off and exit, with no handoff.
                // Stopping the session gives the DART group back; the kernel turns isp_sys off.
                if let Some(camera) = lazy.camera.as_mut().filter(|c| c.0.streaming.is_some()) { camera.stop(); }
                return (0, String::from("isp: stopping as asked"));
            }
            server.poll(&mut lazy);
            let streaming = lazy.camera.as_ref().is_some_and(|c| c.0.streaming.is_some());
            if streaming {
                let camera = lazy.camera.as_mut().unwrap();
                if let Err(line) = camera.0.pump() {
                    // The firmware stopped answering: turn the camera off and say so to the client and the indicator.
                    println!("isp: session {} failed: {line}", camera.0.sessions);
                    camera.stop();
                    server.stopped();
                }
                // A frame the pump just finished goes to a waiting client now, not at the next wake.
                server.poll(&mut lazy);
            }
            let streaming = lazy.camera.as_ref().is_some_and(|c| c.0.streaming.is_some());
            // With the interrupt, wake for a message, a client's FRAME wait running out, or at most every 100 ms
            // while streaming in case the firmware has gone quiet.
            let deadline = match (&irq, streaming) {
                (None, true) => sys::after_ms(1),
                (Some(_), true) => server.deadline().unwrap_or(u64::MAX).min(sys::after_ms(100)),
                (_, false) => server.deadline().unwrap_or(u64::MAX).min(sys::after_ms(1_000)),
            };
            let _ = match &irq {
                Some(irq) => irq.wait(deadline),
                None => sys::notify_wait(events, deadline),
            };
        }
    }

    /// The camera service's backend before and after the hardware is first opened.
    struct Lazy<'a> {
        camera: Option<Camera>,
        open: &'a mut dyn FnMut() -> Result<Camera, String>,
        /// Kept here until the hardware is first opened.
        controls: apple_isp::Controls,
    }

    fn to_service(c: apple_isp::Controls) -> oscar_camera::Controls {
        oscar_camera::Controls { auto_exposure: c.auto_exposure, scene_white_balance: c.scene_white_balance, low_light: c.low_light,
            flicker_hz: c.flicker_hz }
    }
    fn from_service(c: oscar_camera::Controls) -> apple_isp::Controls {
        apple_isp::Controls { auto_exposure: c.auto_exposure, scene_white_balance: c.scene_white_balance, low_light: c.low_light,
            flicker_hz: c.flicker_hz }
    }
    impl Backend for Lazy<'_> {
        fn modes(&self) -> Vec<Mode> {
            IMX558.iter().map(|p| Mode::nv12(p.width, p.height, p.stride(), 30_000)).collect()
        }
        fn start(&mut self, mode: usize) -> oscar_camera::Result<Vec<Handle>> {
            if self.camera.is_none() {
                match (self.open)() {
                    Ok(mut camera) => {
                        camera.0.controls = self.controls;
                        self.camera = Some(camera);
                    }
                    Err(line) => {
                        println!("isp: the camera could not be opened: {line}");
                        return Err(oscar_camera::Error::Unavailable);
                    }
                }
            }
            self.camera.as_mut().unwrap().start(mode)
        }
        fn take(&mut self) -> Option<FrameInfo> {
            self.camera.as_mut()?.take()
        }
        fn release(&mut self, buffer: u32) {
            if let Some(camera) = &mut self.camera { camera.release(buffer); }
        }
        fn stop(&mut self) {
            if let Some(camera) = &mut self.camera { camera.stop(); }
        }
        fn controls(&self) -> oscar_camera::Controls {
            to_service(self.controls)
        }
        fn set_controls(&mut self, controls: oscar_camera::Controls) -> oscar_camera::Result<oscar_camera::Controls> {
            let wanted = from_service(controls);
            if let Some(camera) = &mut self.camera {
                if let Err(line) = camera.0.set_controls(wanted) {
                    // A session keeps what it had; the next one starts with the change.
                    println!("isp: controls: {line}");
                    camera.0.controls = wanted;
                    self.controls = wanted;
                    return Err(oscar_camera::Error::Unavailable);
                }
            }
            self.controls = wanted;
            println!("isp: controls: auto-exposure {}, scene white balance {}, low light {}, flicker {} Hz", wanted.auto_exposure,
                wanted.scene_white_balance, wanted.low_light, wanted.flicker_hz);
            Ok(controls)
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
