//! mb86393d: the Sony VAIO PCG-C1MSX's built-in camera, behind Fujitsu's MB86393 (PCI 10cf:2011, Sony's "MPEG2
//! R-Engine"), as the camera service (user/camera/PROTOCOL.md) that the Camera and Photobooth apps use.
//!
//! pcid gives the function. The BIOS leaves its I/O and memory decoding off (vaio/HARDWARE.md, quirk 7); this turns
//! both on, and bus mastering only once the chip has been reset. Its interrupt is line 9, which every PCI function
//! and the SCI share: each wake handles the chip first and answers the line at once, and every wait in the driver
//! goes through that (`Chip::wait_once`), so the line is never kept shut. No IOMMU: the two 64 KB DMA chunks are
//! physical memory (`@resource/dma-physical`).
//!
//! The chip runs microcode that is Sony's and never in Dross: each session reads it from the machine's own Windows
//! partition through filedisk (`@...=microcode`: a `copyN` on filedisk's line, a read-only view of
//! `/WINDOWS/system32/drivers/SONYMCAP.DAT` on C:) and loads it only if its SHA-256 is the one this driver was written
//! against. The camera module's power goes through the SPIC, acpid's (`@...=spic`, acpid's `camera` channel).
//!
//! Nothing is powered until a client starts the camera. A session reads and loads the microcode, starts it, sets
//! the camera input up, turns the module on, starts a raw capture and turns the stream's YUY2 into NV12 in three
//! frame buffers the client maps. Stopping ends the capture, turns the module off, holds the chip in reset, turns
//! bus mastering off (read back) and only then gives the DMA memory back.
//!
//! With a `services` handle (a broker admin connection) it serves `camera` and `camera/status` until init asks it
//! to stop. Without one it is a hardware kit (vaio/camera-1.conf to camera-3.conf): `%stage=0` only asks filedisk for
//! the microcode and checks it (no chip needed); `%stage=1` finds the chip, resets it and counts
//! interrupts for `%seconds`; `%stage=2` also loads and starts the microcode, sets the camera input up and reads the
//! video decoder's identity over the chip's I2C bus (with `%trace=1`, every command sent whatever the one before did,
//! as XP sends them, `%watch-ms` of watching the mailbox before the first, and each exchange's events and register
//! changes printed: vaio/camera-2b.conf; with `%probe=1` first, two back-to-back reads of `BUSY` at the start and
//! 50 ms after it is written zero: vaio/camera-2c.conf); `%stage=3` (the default) also captures `%frames` frames at
//! `%size` (0: 320x240, 1: 640x480) and draws the last one's luma on the screen. `%order=uyvy` takes the stream's
//! bytes as UYVY rather than YUY2.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
dross_rt::main!(driver::main, stack = 64 * 1024);

#[cfg(target_os = "none")]
mod driver {
    use alloc::{format, string::String, vec::Vec};
    use dross_abi::{rights, vm};
    use dross_rt::{
        Error, FOREVER, Handle,
        bootstrap::Bootstrap,
        owned::OwnedHandle,
        pci::{Device, DmaBuffer, DmaSpace, IrqEvent, Mmio, Pci, bdf_string},
        port::Ports,
        protocol::vaio_sleep::{Gate, Op, Request, Status},
        println,
        service::stop_message,
        sys,
    };
    use mb86393::{
        DEVICE, Fault, SUBSYSTEM, VENDOR,
        capture::{self, Frames, SIZES, Session},
        chip::{Bus, CHUNK_BYTES, CHUNKS, Chip, control, window},
        frame::{self, Assembler, Lanes, Order},
        mailbox::{self, Event, Mailbox, Record, Trace},
        microcode_known,
        module::{self, Spic},
    };
    use oscar_camera::{FrameInfo, Mode, server::{Backend, Server}};

    const IRQ: u64 = 1;
    const SERVE: u64 = 2;
    const STOP: u64 = 4;
    /// A reply on the microcode or SPIC channel.
    const REPLY: u64 = 8;
    const S3: u64 = 16;
    /// Frame buffers a session shares with its client.
    const FRAMES: usize = 3;
    /// PCI command register bits.
    const IO_SPACE: u32 = 1;
    const MEMORY_SPACE: u32 = 2;
    const BUS_MASTER: u32 = 4;

    /// The function's registers, its DMA chunks and this program's waits, as `Bus`.
    struct Hardware {
        ports: Ports,
        window: Mmio,
        device: Device,
        chunks: Vec<DmaBuffer>,
        notify: Handle,
        irq: IrqEvent,
        stop: Option<Handle>,
        stopping: bool,
    }

    impl Hardware {
        fn check_stop(&mut self) -> bool {
            if !self.stopping {
                self.stopping = self.stop.is_some_and(stop_message);
            }
            self.stopping
        }

        /// Bus mastering on or off, read back.
        fn bus_master(&mut self, on: bool) -> bool {
            let Ok(command) = self.device.config_read(4, 2) else { return false };
            let wanted = if on { command | BUS_MASTER } else { command & !BUS_MASTER };
            let _ = self.device.config_write(4, 2, wanted);
            self.device.config_read(4, 2).is_ok_and(|now| (now & BUS_MASTER != 0) == on)
        }
    }

    impl Bus for Hardware {
        fn control_read(&mut self, offset: u16) -> u32 {
            self.ports.read32(offset)
        }
        fn control_write(&mut self, offset: u16, value: u32) {
            self.ports.write32(offset, value)
        }
        fn window_read(&mut self, offset: u32) -> u32 {
            self.window.read32(offset as usize)
        }
        fn window_write(&mut self, offset: u32, value: u32) {
            self.window.write32(offset as usize, value)
        }
        fn now_us(&mut self) -> u64 {
            sys::clock() / 1_000
        }
        fn wait(&mut self, until_us: u64) -> bool {
            let woke = sys::notify_wait(self.notify, until_us.saturating_mul(1_000)).unwrap_or(0);
            self.check_stop();
            woke & IRQ != 0
        }
        fn answered(&mut self) {
            let _ = self.irq.ack();
        }
        fn stopping(&mut self) -> bool {
            self.check_stop()
        }
        fn chunk_address(&self, index: usize) -> u32 {
            self.chunks[index].iova as u32
        }
        fn chunk(&self, index: usize) -> &[u8] {
            &self.chunks[index].slice()[..CHUNK_BYTES as usize]
        }
    }

    /// How a request waits for its reply: with the chip, handling it and the line on every wake; or, before there
    /// is a chip (`%stage=0`), on the notification alone.
    trait Waits {
        fn now_us(&mut self) -> u64;
        fn stopping(&mut self) -> bool;
        fn wait_until(&mut self, until_us: u64);
    }

    impl Waits for Chip<Hardware> {
        fn now_us(&mut self) -> u64 {
            self.bus.now_us()
        }
        fn stopping(&mut self) -> bool {
            self.bus.stopping()
        }
        fn wait_until(&mut self, until_us: u64) {
            self.wait_once(until_us);
        }
    }

    /// A notification the reply channel is bound to.
    struct Plain(Handle);

    impl Waits for Plain {
        fn now_us(&mut self) -> u64 {
            sys::clock() / 1_000
        }
        fn stopping(&mut self) -> bool {
            false
        }
        fn wait_until(&mut self, until_us: u64) {
            let _ = sys::notify_wait(self.0, until_us.saturating_mul(1_000));
        }
    }

    /// Sends `request` on `channel` and waits up to `ms` for the reply, handling the chip and the line meanwhile.
    fn call(waits: &mut impl Waits, channel: Handle, request: &[u8], ms: u64, reply: &mut [u8], handles: &mut [Handle]) -> Result<(usize, usize), String> {
        sys::channel_write(channel, request, &[]).map_err(|error| format!("{error:?}"))?;
        let until = waits.now_us() + ms * 1_000;
        loop {
            match sys::channel_read(channel, reply, handles, 0) {
                Ok(got) => return Ok(got),
                Err(Error::ShouldWait | Error::TimedOut) => {}
                Err(error) => return Err(format!("{error:?}")),
            }
            if waits.now_us() >= until {
                return Err(format!("no answer in {ms} ms"));
            }
            if waits.stopping() {
                return Err(String::from("stopping"));
            }
            waits.wait_until(until);
        }
    }

    /// The camera module's SPIC commands through acpid.
    struct AcpiSpic<'a> {
        channel: Handle,
        chip: &'a mut Chip<Hardware>,
    }

    impl AcpiSpic<'_> {
        fn send(&mut self, command: u8, argument: u8, value: u8) -> Result<u8, Fault> {
            let mut reply = [0u8; 16];
            let request = [b'C', b'M', b'Q', b'1', command, argument, value, 0];
            match call(self.chip, self.channel, &request, 1_000, &mut reply, &mut []) {
                Ok((12, 0)) if &reply[..4] == b"CMV1" && reply[4..8] == [0; 4] => Ok(reply[8]),
                Ok(_) => Err(Fault::Spic),
                Err(_) if self.chip.bus.stopping() => Err(Fault::Stopped),
                Err(_) => Err(Fault::Spic),
            }
        }
    }

    impl Spic for AcpiSpic<'_> {
        fn call2(&mut self, command: u8, argument: u8) -> Result<u8, Fault> {
            self.send(command, argument, 0)
        }
        fn call3(&mut self, command: u8, argument: u8, value: u8) -> Result<u8, Fault> {
            self.send(command, argument, value)
        }
        fn pause(&mut self, ms: u32) -> bool {
            self.chip.pause(ms as u64 * 1_000);
            !self.chip.bus.stopping()
        }
    }

    /// The microcode as filedisk copied it, mapped read-only.
    struct Microcode {
        memory: Handle,
        at: u64,
        pages: u64,
        size: usize,
    }

    impl Microcode {
        fn bytes(&self) -> &[u8] {
            // SAFETY: mapped below for `pages` >= `size` bytes, read-only, until drop.
            unsafe { core::slice::from_raw_parts(self.at as *const u8, self.size) }
        }
    }

    impl Drop for Microcode {
        fn drop(&mut self) {
            let _ = sys::vm_unmap(self.at, self.pages);
            let _ = sys::close(self.memory);
        }
    }

    /// Asks filedisk for the microcode (a `copyN` of its line).
    fn fetch(waits: &mut impl Waits, channel: Handle) -> Result<Microcode, String> {
        let mut reply = [0u8; 16];
        let mut handles = [Handle(0); 1];
        let got = call(waits, channel, b"FCQ1\0\0\0\0", 30_000, &mut reply, &mut handles)
            .map_err(|line| format!("filedisk's copy of the microcode: {line}"))?;
        let status = i32::from_le_bytes(reply[4..8].try_into().unwrap());
        let size = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as usize;
        if got != (12, 1) || &reply[..4] != b"FCA1" || status != 0 {
            for &handle in &handles[..got.1.min(1)] {
                let _ = sys::close(handle);
            }
            return Err(format!("filedisk did not copy the microcode (status {status}; its log says why)"));
        }
        let memory = handles[0];
        let pages = sys::mem_size(memory).unwrap_or(0);
        if (size as u64) > pages {
            let _ = sys::close(memory);
            return Err(format!("filedisk's copy is {pages} bytes for a {size}-byte file"));
        }
        match sys::vm_map(memory, 0, pages, 0, vm::READ) {
            Ok(at) => Ok(Microcode { memory, at, pages, size }),
            Err(error) => {
                let _ = sys::close(memory);
                Err(format!("mapping the microcode: {error:?}"))
            }
        }
    }

    /// One NV12 frame buffer, mapped here; the client maps its own share.
    struct FrameBuffer {
        memory: Handle,
        at: u64,
        bytes: u64,
    }

    impl FrameBuffer {
        fn new(bytes: usize) -> Result<Self, Error> {
            let bytes = (bytes as u64).next_multiple_of(4096);
            let memory = sys::mem_create(bytes, 0)?;
            match sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE) {
                Ok(at) => Ok(Self { memory, at, bytes }),
                Err(error) => {
                    let _ = sys::close(memory);
                    Err(error)
                }
            }
        }
    }

    impl AsMut<[u8]> for FrameBuffer {
        fn as_mut(&mut self) -> &mut [u8] {
            // SAFETY: this buffer's own mapping of `bytes` bytes, alive until drop.
            unsafe { core::slice::from_raw_parts_mut(self.at as *mut u8, self.bytes as usize) }
        }
    }

    impl Drop for FrameBuffer {
        fn drop(&mut self) {
            let _ = sys::vm_unmap(self.at, self.bytes);
            let _ = sys::close(self.memory);
        }
    }

    /// A session under way.
    struct Live {
        session: Session,
        assembler: Assembler,
        frames: Frames,
        buffers: Vec<FrameBuffer>,
        started: u64,
    }

    struct Camera {
        chip: Chip<Hardware>,
        mailbox: Mailbox,
        space: DmaSpace,
        microcode: Option<Handle>,
        spic: Option<Handle>,
        order: Order,
        live: Option<Live>,
        module_on: bool,
        stopped_at: Option<u64>,
        sessions: u32,
        /// The first chunks of each session's stream, by byte position.
        lanes: Lanes,
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    impl Camera {
        /// No capture session crosses S3. The normal idle state is reset asserted, no DMA chunks,
        /// module off. The first client start after WAKE follows the usual cold firmware load.
        fn sleep_request(&mut self, request: Request) -> Status {
            let restore = matches!(request.op, Op::Wake | Op::Cancel);
            let failed = if restore { Status::Uncertain } else { Status::Refused };
            if self.live.is_some() || self.module_on || !self.chip.bus.chunks.is_empty() {
                println!("mb86393: suspend {:?}: capture, module power or DMA allocations not idle", request.op);
                return failed;
            }
            // Verify the retained BAR mappings and D0 before any port access. pcid separately
            // proves configuration/IRQ routing before releasing this owner on wake.
            let bus = &self.chip.bus;
            let device = &bus.device;
            if device.config_read(0, 4) != Ok((u32::from(DEVICE) << 16) | u32::from(VENDOR))
                || device.config_read(4, 2).map(|c| c & 7) != Ok(IO_SPACE | MEMORY_SPACE)
                || device.config_read(0x10, 4) != Ok(u32::from(bus.ports.base()) | 1)
                || device.config_read(0x14, 4).map(|bar| u64::from(bar & !0xf)) != Ok(device.info.bars[1].phys)
                || device.config_read(0x40, 1) != Ok(1) || device.config_read(0x44, 2).map(|pm| pm & 3) != Ok(0) {
                println!("mb86393: suspend {:?}: idle PCI mapping or D0 not verified", request.op);
                return failed;
            }
            if restore {
                self.chip.power_down();
            }
            if self.chip.held_off() {
                Status::Done
            } else {
                println!("mb86393: suspend {:?}: IRQ mask, DMA idle or reset not verified", request.op);
                failed
            }
        }

        /// Loads and starts the microcode, with the DMA chunks in place and bus mastering on, then sets the camera
        /// input up: the chip ready for a capture. Returns how long the firmware took to start.
        fn bring_up(&mut self) -> Result<u32, String> {
            let took = self.start_firmware()?;
            capture::prepare(&mut self.chip, &mut self.mailbox).map_err(|fault| format!("the camera input's settings: {fault:?}"))?;
            Ok(took)
        }

        /// Loads and starts the microcode, with the DMA chunks in place and bus mastering on: the chip ready for
        /// commands. Returns how long the firmware took to start.
        fn start_firmware(&mut self) -> Result<u32, String> {
            let channel = self.microcode.ok_or("no `microcode` channel (filedisk's `copy`): nothing to load")?;
            let code = fetch(&mut self.chip, channel)?;
            let (known, digest) = microcode_known(code.bytes());
            if !known {
                return Err(format!("{} is not the microcode this driver knows ({} bytes, SHA-256 {}); not loaded",
                    "SONYMCAP.DAT", code.size, hex(&digest)));
            }
            while self.chip.bus.chunks.len() < CHUNKS {
                let buffer = self.space.alloc(CHUNK_BYTES as usize).map_err(|error| format!("DMA memory: {error:?}"))?;
                let end = buffer.iova + buffer.len as u64;
                self.chip.bus.chunks.push(buffer);
                if end > 1 << 32 {
                    return Err(format!("DMA memory ends at {end:#x}, beyond the chip's 32 bits"));
                }
            }
            let took = self.chip.boot(code.bytes()).map_err(|fault| format!("the microcode did not start: {fault:?}"))?;
            drop(code);
            // The chip is reset and its DMA engine at rest: now it may reach memory.
            if !self.chip.bus.bus_master(true) {
                return Err(String::from("bus mastering did not turn on"));
            }
            Ok(took)
        }

        fn module_on(&mut self) -> Result<module::Module, String> {
            let channel = self.spic.ok_or("no `spic` channel (acpid's `camera`): the camera module can't be powered")?;
            self.module_on = true;
            let module = module::power_on(&mut AcpiSpic { channel, chip: &mut self.chip })
                .map_err(|fault| format!("the camera module: {fault:?}"))?;
            println!("mb86393: camera module on: power after {:?} ms, ready after {:?} ms, status {:#04x}, revision {:#04x}, ROM \
                      {:#04x}, {} settings refused", module.powered_ms, module.ready_ms, module.status, module.revision,
                     module.rom, module.refused);
            Ok(module)
        }

        /// Everything off, in the order that keeps memory safe: the capture, the module, the chip held in reset, bus
        /// mastering off (read back), and only then the DMA memory given back. Returns whether that was proven.
        fn shut(&mut self) -> bool {
            let mut line = String::new();
            if let Some(live) = self.live.take() {
                let chunks = live.session.chunks;
                if let Err(fault) = live.session.stop(&mut self.chip, &mut self.mailbox) {
                    line.push_str(&format!("capture stop: {fault:?}; "));
                }
                println!("mb86393: session {}: {} frames, {} dropped for want of a buffer, {} not taken in time, {} chunks in {} ms",
                    self.sessions, live.frames.sequence, live.frames.dropped, live.frames.replaced, chunks,
                    (sys::clock() - live.started) / 1_000_000);
                drop(live.buffers);
                self.stopped_at = Some(self.chip.bus.now_us());
            }
            if self.module_on {
                if let Some(channel) = self.spic {
                    if let Err(fault) = module::power_off(&mut AcpiSpic { channel, chip: &mut self.chip }) {
                        line.push_str(&format!("module off: {fault:?}; "));
                    } else {
                        self.module_on = false;
                    }
                }
            }
            self.chip.power_down();
            let quiet = self.chip.bus.bus_master(false);
            let mut clean = quiet;
            if !self.chip.bus.chunks.is_empty() {
                if quiet {
                    self.chip.bus.chunks.clear();
                    // SAFETY: the chip is held in reset and bus mastering reads off; the chunks' views are gone.
                    clean = unsafe { self.space.reclaim_physical_quiescent() }.is_ok();
                } else {
                    // Kept: memory the chip might still reach is never given back.
                    line.push_str("bus mastering did not read off: DMA memory kept; ");
                }
            }
            if !line.is_empty() {
                println!("mb86393: {line}");
            }
            clean && !self.module_on
        }

        /// The chunk the last transfer filled, into the frames.
        fn pump(&mut self) -> Result<(), Fault> {
            let Camera { chip, live, lanes, .. } = self;
            let Some(live) = live.as_mut() else { return Ok(()) };
            if let Some(index) = live.session.pump(chip)? {
                let data = chip.bus.chunk(index);
                if live.session.chunks <= 4 {
                    lanes.add(data);
                }
                live.frames.take_stream(&mut live.assembler, data, &mut live.buffers, sys::clock());
            }
            Ok(())
        }

        /// One pass of the loop: the chip's interrupts, the firmware's messages, the line answered, the stream.
        fn poll(&mut self) -> Result<(), Fault> {
            self.chip.service();
            self.mailbox.service(&mut self.chip);
            self.chip.bus.answered();
            self.pump()
        }

        fn deadline_us(&self) -> u64 {
            self.live.as_ref().map_or(u64::MAX, |live| live.session.deadline_us())
        }

        fn open(&mut self, mode: usize) -> Result<Vec<Handle>, String> {
            let size = SIZES[mode];
            let assembler = Assembler::new(size.width as usize, size.height as usize, self.order);
            let mut buffers = Vec::new();
            let mut shared = Vec::new();
            let unshare = |shared: Vec<Handle>| shared.into_iter().for_each(|handle| { let _ = sys::close(handle); });
            for _ in 0..FRAMES {
                let made = FrameBuffer::new(assembler.frame_bytes())
                    .and_then(|buffer| sys::dup(buffer.memory, rights::READ | rights::MAP | rights::TRANSFER).map(|copy| (buffer, copy)));
                match made {
                    Ok((buffer, copy)) => {
                        buffers.push(buffer);
                        shared.push(copy);
                    }
                    Err(error) => {
                        unshare(shared);
                        return Err(format!("frame memory: {error:?}"));
                    }
                }
            }
            self.sessions += 1;
            self.lanes = Lanes::default();
            let started = sys::clock();
            let brought = self.bring_up().and_then(|took| {
                println!("mb86393: session {}: microcode started in {took} ms", self.sessions);
                self.module_on()
            }).and_then(|_| {
                let since = self.stopped_at.map(|at| self.chip.bus.now_us() - at);
                Session::start(&mut self.chip, &mut self.mailbox, size, since).map_err(|fault| format!("the capture: {fault:?}"))
            });
            match brought {
                Ok(session) => {
                    self.live = Some(Live { session, assembler, frames: Frames::new(FRAMES), buffers, started });
                    println!("mb86393: session {}: capturing {}x{} after {} ms", self.sessions, size.width, size.height,
                        (sys::clock() - started) / 1_000_000);
                    Ok(shared)
                }
                Err(line) => {
                    unshare(shared);
                    drop(buffers);
                    self.shut();
                    Err(line)
                }
            }
        }
    }

    impl Backend for Camera {
        fn modes(&self) -> Vec<Mode> {
            SIZES.iter().map(|size| Mode::nv12(size.width, size.height, size.width, 30_000)).collect()
        }
        fn start(&mut self, mode: usize) -> oscar_camera::Result<Vec<Handle>> {
            if mode >= SIZES.len() {
                return Err(oscar_camera::Error::Malformed);
            }
            if self.live.is_some() {
                return Err(oscar_camera::Error::BadState);
            }
            self.open(mode).map_err(|line| {
                println!("mb86393: session {} did not start: {line}", self.sessions);
                oscar_camera::Error::Unavailable
            })
        }
        fn take(&mut self) -> Option<FrameInfo> {
            let (buffer, sequence, timestamp) = self.live.as_mut()?.frames.take()?;
            Some(FrameInfo { buffer: buffer as u32, sequence, timestamp })
        }
        fn release(&mut self, buffer: u32) {
            if let Some(live) = self.live.as_mut() {
                live.frames.release(buffer as usize);
            }
        }
        fn stop(&mut self) {
            if !self.shut() {
                println!("mb86393: session {}: the stop was not proven clean", self.sessions);
            }
        }
    }

    /// A run with nothing to serve waits for init's stop: exiting would only start it again at once.
    fn wait_for_stop(stop: Option<Handle>, owner: Option<Handle>, absent: Option<&Pci>) -> (i32, String) {
        let Ok(wake) = sys::notify_create() else { return (1, String::from("mb86393: no notification")) };
        if let Some(stop) = stop {
            let _ = sys::channel_bind(stop, wake, STOP);
        }
        let mut gate = Gate::default();
        if let Some(ch) = owner {
            if let Err(error) = sys::channel_bind(ch, wake, S3) {
                return (1, format!("mb86393: suspend endpoint: {error:?}"));
            }
        }
        loop {
            if let Some(ch) = owner {
                if let Err(error) = gate.poll(ch, |_| {
                    if absent.is_some_and(|pci| pci.find(VENDOR, DEVICE, 0) == Err(Error::NotFound)) {
                        Status::Done
                    } else {
                        Status::Refused
                    }
                }) {
                    println!("mb86393: suspend endpoint: {error:?}");
                }
            }
            if !gate.parked() && stop.is_some_and(stop_message) {
                break;
            }
            if stop.is_none() {
                return (0, String::from("mb86393: done"));
            }
            let _ = sys::notify_wait(wake, FOREVER);
        }
        (0, String::from("mb86393: stopping as asked"))
    }

    /// The control registers, and the window's words once the chip is out of reset (`aperture`) and once the
    /// firmware runs (`firmware`). The window is never read while the chip is held in reset: XP never does, and
    /// what the chip does then with a read isn't known. `BUSY` isn't read: a read may take the mailbox.
    fn registers(chip: &mut Chip<Hardware>, aperture: bool, firmware: bool) -> String {
        let bus = &mut chip.bus;
        let mut line = format!("status {:#010x} enable {:#010x} DMA {:#010x} GPIO {:#010x} inputs {:#010x}",
            bus.control_read(control::STATUS), bus.control_read(control::ENABLE), bus.control_read(control::DMA_CONTROL),
            bus.control_read(control::GPIO), bus.control_read(control::GPIO_IN));
        if aperture {
            line.push_str(&format!("; aperture {:#010x}", chip.read(window::APERTURE)));
        }
        if firmware {
            line.push_str(&format!(", doorbell {:#x}", chip.read(window::TO_HOST)));
        }
        line
    }

    /// One event of a mailbox trace in a line that fits log-pages' row after `mb86393d: mb86393: `.
    fn trace_line(record: &Record) -> String {
        let what = match record.event {
            Event::Seen(seen) => format!("busy={} bell={:x} st={:02x} ans={:08x} m{}", match seen.busy {
                Some((value, failed)) => format!("{value:x}{}", if failed { "!" } else { "" }),
                None => String::from("-"),
            }, seen.bell, seen.status, seen.answer, seen.messages),
            Event::Sent(word) => format!("sent {word:08x}"),
            Event::Answer(word) => format!("answer {word:08x}"),
            Event::Unasked(word) => format!("unasked {word:08x}, acknowledged"),
            Event::Stray(word) => format!("stray {word:08x}"),
            Event::BusyTimeout => String::from("busy for 3 s: dropped"),
            Event::NoAnswer => String::from("no answer in 1 s"),
            Event::Released => String::from("busy:=0"),
        };
        format!("+{}.{} #{} {what}", record.us / 1_000, record.us % 1_000 / 100, record.exchange)
    }

    /// A kit's mailbox trace (`%trace=1`): how to read it, each event, and the counts over every exchange.
    fn print_trace(mailbox: &Mailbox, chip: &Chip<Hardware>) {
        let Some(trace) = mailbox.trace.as_ref() else { return };
        println!("mb86393: trace: +ms since the start, #exchange (0: the watch), busy as last read to take the mailbox \
                  (! a failed read, - not read), bell, status, answer's first word, m: messages rung so far");
        for record in &trace.records {
            println!("mb86393: {}", trace_line(record));
        }
        if trace.dropped > 0 {
            println!("mb86393: trace: {} more ordinary events not kept", trace.dropped);
        }
        let counts = mailbox.counts;
        println!("mb86393: mailbox: {} exchanges, {} answered in {}-{} ms, {} busy timeouts, {} unanswered, {} unasked, {} \
                  strays; busy waited at most {} ms", counts.exchanges, counts.answered, counts.answer_us.0 / 1_000,
                 counts.answer_us.1 / 1_000, counts.busy_timeouts, counts.no_answers, mailbox.unasked, mailbox.strays,
                 counts.busy_us / 1_000);
        println!("mb86393: the line woke us {} times with the chip's status pending, {} without; status pending at {} of \
                  {} checks; {} messages rung", chip.line_wakes.0, chip.line_wakes.1, chip.interrupts.0,
                 chip.interrupts.0 + chip.interrupts.1, chip.messages);
    }

    /// A read of `BUSY` as a kit prints it.
    fn busy_text((value, failed): (u32, bool)) -> String {
        format!("{value:#x}{}", if failed { " (failed)" } else { "" })
    }

    /// The last frame's luma drawn in characters: columns and rows, which with the `mb86393: |` before each row fit
    /// log-pages' 66 columns, and two of its 8-row pages in the large letters (`font=large`) that a camera on the
    /// Mac reads the VAIO's screen through.
    const SKETCH: (usize, usize) = (48, 16);

    /// The hardware kit's run (vaio/camera-N.conf): each stage what the one before did, and one step more.
    fn kit(camera: &mut Camera, boot: &Bootstrap) -> (i32, String) {
        let stage = boot.value_u64("stage").unwrap_or(3);
        let seconds = boot.value_u64("seconds").unwrap_or(10).min(600);
        println!("mb86393: stage {stage}: held in reset: {}", registers(&mut camera.chip, false, false));
        camera.chip.reset();
        println!("mb86393: after the reset: {}", registers(&mut camera.chip, true, false));
        if stage == 1 {
            camera.chip.pause(seconds * 1_000_000);
            let clean = camera.shut();
            let (ours, others) = camera.chip.line_wakes;
            let line = format!("{seconds} s on the line, {ours} wakes the chip's, {others} other devices'; chip held in reset, \
                                bus mastering {}", if clean { "off" } else { "NOT off" });
            return if clean { (0, format!("mb86393: stage 1 done: {line}")) } else { (1, format!("mb86393: stage 1 failed: {line}")) };
        }
        if stage == 2 {
            // In the order of XP's start (XP 0x14325, 0x14173): the firmware, the camera input's settings (XP
            // 0x1ca64), then the decoder's identity with its power on. Each is reported whatever the one before did.
            let tracing = boot.value_u64("trace") == Some(1);
            let watch_ms = boot.value_u64("watch-ms").unwrap_or(0).min(5_000);
            let probing = boot.value_u64("probe") == Some(1);
            let result = camera.start_firmware().and_then(|took| {
                // What a read does to BUSY, before anything else reads the window: two reads back to back, then BUSY
                // written zero; 50 ms later two more, and zero again. Nothing else reads BUSY before or between.
                let probe = probing.then(|| {
                    let start = mailbox::busy_pair(&mut camera.chip);
                    camera.chip.pause(50_000);
                    let later = mailbox::busy_pair(&mut camera.chip);
                    camera.chip.pause(50_000);
                    (start, later)
                });
                println!("mb86393: microcode started in {took} ms: {}", registers(&mut camera.chip, true, true));
                if let Some((start, later)) = probe {
                    println!("mb86393: busy, first reads after the start: {} then {}, {} us apart; 50 ms after busy:=0: {} \
                              then {}, {} us apart; busy:=0 after each", busy_text(start.first), busy_text(start.second),
                             start.apart_us, busy_text(later.first), busy_text(later.second), later.apart_us);
                }
                let input = if tracing {
                    camera.mailbox.trace = Some(Trace::new(camera.chip.bus.now_us()));
                    camera.mailbox.watch(&mut camera.chip, watch_ms * 1_000);
                    let each = capture::prepare_each(&mut camera.chip, &mut camera.mailbox);
                    let taken = each.iter().filter(|(_, result)| result.is_ok()).count();
                    let failed: Vec<String> = each.iter().filter_map(|(name, result)| result.err().map(|fault| format!("{}: {fault:?}",
                        if *name == 0 { String::from("idle") } else { format!("{name:#06x}") }))).take(3).collect();
                    println!("mb86393: camera input: {taken} of {} sent taken (idle and {} settings){}{}", each.len(),
                        capture::CAMERA_INPUT.len(), if failed.is_empty() { "" } else { "; " }, failed.join(", "));
                    match each.iter().find_map(|(_, result)| result.err()) {
                        Some(fault) => Err(fault),
                        None if each.len() == capture::CAMERA_INPUT.len() + 1 => Ok(()),
                        None => Err(Fault::MailboxBusy),
                    }
                } else {
                    capture::prepare(&mut camera.chip, &mut camera.mailbox)
                };
                println!("mb86393: camera input settings: {input:?}");
                camera.chip.decoder_power(true);
                let identity = mailbox::decoder_identity(&mut camera.mailbox, &mut camera.chip);
                camera.chip.decoder_power(false);
                let name = match identity {
                    Ok(mailbox::SAA7114) => "a SAA7114",
                    Ok(mailbox::SAA7115) => "a SAA7115",
                    Ok(_) => "neither SAA7114 nor SAA7115",
                    Err(_) => "no answer",
                };
                println!("mb86393: decoder at {:#04x}: {identity:x?} ({name})", mailbox::DECODER);
                if tracing {
                    print_trace(&camera.mailbox, &camera.chip);
                }
                let passed = input.is_ok() && matches!(identity, Ok(mailbox::SAA7114 | mailbox::SAA7115));
                Ok((passed, format!("decoder {name}; camera input settings {}; {} unasked messages, {} window retries",
                    match input { Ok(()) => String::from("taken"), Err(fault) => format!("{fault:?}") },
                    camera.mailbox.unasked, camera.chip.window_errors)))
            });
            let clean = camera.shut();
            let stopped = if clean { "clean" } else { "NOT clean" };
            return match result {
                Ok((true, line)) if clean => (0, format!("mb86393: stage 2 done: {line}; stopped {stopped}")),
                Ok((_, line)) => (1, format!("mb86393: stage 2 failed: {line}; stopped {stopped}")),
                Err(line) => (1, format!("mb86393: stage 2 failed: {line}; stopped {stopped}")),
            };
        }
        let mode = boot.value_u64("size").unwrap_or(0).min(SIZES.len() as u64 - 1) as usize;
        let count = boot.value_u64("frames").unwrap_or(30).clamp(1, 3_000);
        let size = SIZES[mode];
        let (width, height) = (size.width as usize, size.height as usize);
        match camera.start(mode) {
            Ok(handles) => handles.into_iter().for_each(|handle| { let _ = sys::close(handle); }),
            Err(_) => return (1, String::from("mb86393: stage 3 failed: the camera did not start (the line before says why)")),
        }
        let until = sys::after_ms(5_000 + count * 200);
        let (mut seen, mut first, mut last) = (0u64, 0u64, 0u64);
        let mut sketch = String::new();
        let mut failure = None;
        while seen < count {
            if let Err(fault) = camera.poll() {
                failure = Some(format!("{fault:?}"));
                break;
            }
            if let Some(info) = camera.take() {
                seen += 1;
                if seen == 1 {
                    first = info.timestamp;
                }
                last = info.timestamp;
                let live = camera.live.as_mut().unwrap();
                let frame = live.buffers[info.buffer as usize].as_mut();
                let s = frame::stats(frame, width, height);
                if seen <= 3 || seen == count {
                    println!("mb86393: frame {seen} (sequence {}): luma mean {} min {} max {}, Cb {} Cr {}", info.sequence,
                        s.luma_mean, s.luma_min, s.luma_max, s.cb_mean, s.cr_mean);
                }
                if seen == count {
                    sketch = frame::sketch(frame, width, height, SKETCH.0, SKETCH.1);
                }
                camera.release(info.buffer);
            }
            if sys::clock() >= until || camera.chip.bus.stopping() {
                failure = Some(format!("{seen} of {count} frames before the deadline"));
                break;
            }
            let deadline = camera.deadline_us().min(until / 1_000);
            camera.chip.bus.wait(deadline);
        }
        let chunks = camera.live.as_ref().map_or(0, |live| live.session.chunks);
        let lanes = camera.lanes;
        camera.stop();
        println!("mb86393: stream bytes 0-3 over its first chunks: min {:?} max {:?} mean {:?}; luma looks like {:?}",
            lanes.min, lanes.max, [0, 1, 2, 3].map(|lane| lanes.mean(lane)), lanes.suggests());
        if !sketch.is_empty() {
            for row in sketch.lines() {
                println!("mb86393: |{row}|");
            }
        }
        let rate = if seen > 1 { (seen - 1) * 1_000_000_000_000 / (last - first).max(1) } else { 0 };
        match failure {
            None => (0, format!("mb86393: stage 3 done: {seen} frames of {width}x{height} in {chunks} chunks, {}.{:03} frames/s",
                rate / 1_000, rate % 1_000)),
            Some(line) => (1, format!("mb86393: stage 3 failed: {line}")),
        }
    }

    /// The function's power state. Owners' configuration dumps show PCI power management (version 2) at 0x40
    /// (vaio/CAMERA.md); a function found in D1-D3 is put in D0 (10 ms, as PCI's D3hot to D0 needs) before its
    /// registers are touched. Says what it found.
    fn full_power(device: &Device) -> String {
        const CAPABILITIES: u32 = 1 << 4;
        const POWER_MANAGEMENT: u32 = 1;
        if device.config_read(6, 2).unwrap_or(0) & CAPABILITIES == 0 {
            return String::from("no capabilities");
        }
        let mut at = device.config_read(0x34, 1).unwrap_or(0) & 0xfc;
        for _ in 0..48 {
            if at < 0x40 {
                break;
            }
            let header = device.config_read(at as u16, 2).unwrap_or(0);
            if header & 0xff == POWER_MANAGEMENT {
                let control = device.config_read(at as u16 + 4, 2).unwrap_or(0);
                if control & 3 == 0 {
                    return format!("power management at {at:#x}, in D0");
                }
                let _ = device.config_write(at as u16 + 4, 2, control & !3);
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
                let now = device.config_read(at as u16 + 4, 2).unwrap_or(0xffff);
                return format!("power management at {at:#x}: D{} put in D{}", control & 3, now & 3);
            }
            at = (header >> 8) & 0xfc;
        }
        String::from("capabilities, but no power management")
    }

    /// `%stage=0`: only the microcode, asked of filedisk and checked, before anything looks for the chip (filedisk's
    /// test-qemu.py `copy`, on a machine with no camera).
    fn fetch_only(boot: &Bootstrap) -> (i32, String) {
        let Some(channel) = boot.handle("microcode") else { return (1, String::from("mb86393: stage 0: no `microcode` channel")) };
        let Ok(notify) = sys::notify_create() else { return (1, String::from("mb86393: no notification")) };
        if sys::channel_bind(channel, notify, REPLY).is_err() {
            return (1, String::from("mb86393: stage 0: could not watch the `microcode` channel"));
        }
        match fetch(&mut Plain(notify), channel) {
            Ok(code) => {
                let (known, digest) = microcode_known(code.bytes());
                (0, format!("mb86393: stage 0: filedisk copied {} bytes, SHA-256 {}: {}", code.size, hex(&digest),
                    if known { "the microcode this driver knows" } else { "not the microcode this driver knows" }))
            }
            Err(line) => (1, format!("mb86393: stage 0 failed: {line}")),
        }
    }

    fn run(boot: &Bootstrap) -> (i32, String) {
        if boot.handle("services").is_none() && boot.value_u64("stage") == Some(0) {
            return fetch_only(boot);
        }
        let owner = boot.handle("s3-owner");
        let stop = dross_rt::service::Service::from(boot).stop_channel();
        let Some(pci) = boot.handle("pci") else { return (1, String::from("mb86393: no `pci` connection")) };
        let pci = Pci::with_timeout(pci, 5_000);
        let bdf = match pci.find(VENDOR, DEVICE, 0) {
            Ok(bdf) => bdf,
            Err(error) => {
                println!("mb86393: no MB86393 ({VENDOR:04x}:{DEVICE:04x}, {error:?}): no camera here");
                return wait_for_stop(stop, owner, (error == Error::NotFound).then_some(&pci));
            }
        };
        let device = match pci.open(bdf) {
            Ok(device) => device,
            Err(error) => return (1, format!("mb86393: pcid would not open {}: {error:?}", bdf_string(bdf))),
        };
        let subsystem = device.config_read(0x2c, 4).unwrap_or(0);
        let line = device.config_read(0x3c, 1).unwrap_or(0xff);
        let power = full_power(&device);
        // I/O and memory decoding on (the BIOS leaves both off); bus mastering waits for the chip's reset.
        let command = device.config_read(4, 2).unwrap_or(0);
        let _ = device.config_write(4, 2, (command | IO_SPACE | MEMORY_SPACE) & !BUS_MASTER);
        let ports = match device.io_bar(0) {
            Ok(ports) if ports.count() >= control::PORTS => ports,
            Ok(ports) => return (1, format!("mb86393: BAR 0 has {:#x} ports, not {:#x}", ports.count(), control::PORTS)),
            Err(error) => return (1, format!("mb86393: BAR 0: {error:?}")),
        };
        if device.info.bars[1].size < window::BYTES as u64 {
            return (1, format!("mb86393: BAR 1 is {:#x} bytes, not 1 MB", device.info.bars[1].size));
        }
        let mmio = match device.map_bar(1) {
            Ok(mmio) => mmio,
            Err(error) => return (1, format!("mb86393: BAR 1: {error:?}")),
        };
        let Some(authority) = boot.handle("resource/dma-physical") else {
            return (1, String::from("mb86393: no `resource/dma-physical`: no DMA"));
        };
        let Ok(notify) = sys::notify_create() else { return (1, String::from("mb86393: no notification")) };
        let irq = match device.enable_msi(notify, IRQ) {
            Ok(irq) => irq,
            Err(error) => return (1, format!("mb86393: no interrupt: {error:?}")),
        };
        if let Some(stop) = stop {
            let _ = sys::channel_bind(stop, notify, STOP);
        }
        let microcode = boot.handle("microcode");
        let spic = boot.handle("spic");
        for channel in [microcode, spic].into_iter().flatten() {
            let _ = sys::channel_bind(channel, notify, REPLY);
        }
        println!("mb86393: MB86393 at {} (subsystem {subsystem:08x}{}), ports {:#x}, window {:#x}, line {line}; command {command:#06x} \
                  from the BIOS; {power}", bdf_string(bdf), if subsystem == SUBSYSTEM { ", the C1MSX's" } else { ", not the C1MSX's" },
                 ports.base(), device.info.bars[1].phys);
        let hardware = Hardware { ports, window: mmio, device, chunks: Vec::new(), notify, irq, stop, stopping: false };
        let order = if boot.value("order") == Some("uyvy") { Order::Uyvy } else { Order::Yuyv };
        let mut camera = Camera {
            chip: Chip::new(hardware),
            mailbox: Mailbox::default(),
            // SAFETY: this run owns the function (pcid OPEN); bus mastering stays off until the chip is reset, and `shut`
            // holds the chip in reset and proves bus mastering off before the memory goes back.
            space: unsafe { DmaSpace::trusted_physical(authority) },
            microcode,
            spic,
            order,
            live: None,
            module_on: false,
            stopped_at: None,
            sessions: 0,
            lanes: Lanes::default(),
        };
        // Whatever ran before (Windows' driver, before a warm restart into Dross) is stopped: the chip held in reset.
        camera.shut();

        let Some(services) = boot.handle("services") else {
            return kit(&mut camera, boot);
        };
        // SAFETY: the bootstrap's handle, used only here.
        let mut server = match Server::register(unsafe { OwnedHandle::from_raw(services) }) {
            Ok(server) => server,
            Err(error) => return (1, format!("mb86393: could not register the camera service: {error:?}")),
        };
        if let Err(error) = server.bind(notify, SERVE) {
            return (1, format!("mb86393: could not watch the camera service: {error:?}"));
        }
        let mut gate = Gate::default();
        if let Some(ch) = owner {
            if let Err(error) = sys::channel_bind(ch, notify, S3) {
                return (1, format!("mb86393: suspend endpoint: {error:?}"));
            }
        }
        println!("mb86393: camera service ready; the chip and the module stay off until a client starts the camera");
        loop {
            if gate.parked() {
                camera.chip.bus.answered();
            } else if let Err(fault) = camera.poll() {
                println!("mb86393: session {} failed: {fault:?}", camera.sessions);
                camera.stop();
                server.stopped();
            }
            if let Some(ch) = owner {
                if let Err(error) = gate.poll(ch, |r| camera.sleep_request(r)) {
                    println!("mb86393: suspend endpoint: {error:?}");
                }
            }
            if gate.parked() {
                // IRQ remains bound, but no register access or client work until CANCEL/WAKE.
                let _ = sys::notify_wait(notify, FOREVER);
                continue;
            }
            if camera.chip.bus.stopping() {
                camera.stop();
                return (0, String::from("mb86393: stopping as asked; the chip held in reset"));
            }
            server.poll(&mut camera);
            let deadline = server.deadline().map_or(u64::MAX, |ns| ns / 1_000).min(camera.deadline_us());
            camera.chip.bus.wait(deadline);
        }
    }

    pub fn main(bootstrap: Handle) -> i32 {
        let boot = Bootstrap::read(bootstrap).expect("bootstrap");
        let _ = sys::close(bootstrap);
        let (code, line) = run(&boot);
        println!("{line}");
        code
    }
}
