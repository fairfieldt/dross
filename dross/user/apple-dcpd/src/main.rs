// SPDX-License-Identifier: GPL-2.0-or-later
//! Internal display service. Wakes the DCP that iBoot left running and drives
//! its iBoot display endpoint: hot-plug state, modes and panel power.
//! Protocol reference: Asahi Linux contributors, m1n1 cf37927d src/rtkit.c,
//! src/afk.c, src/dcp.c and src/dcp_iboot.c.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_dcp::{afk, iboot, scanout};
use apple_rtkit::Rtkit;
use dross_abi::{dma, io, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    pci::{DmaBuffer, DmaSpace},
    println, sys,
};
dross_rt::main!(main);
mod iomfb;

const EP: u8 = iboot::ENDPOINT;

fn map(b: &Bootstrap, name: &str) -> u64 {
    let base = b
        .value_u64(&alloc::format!("{name}-base"))
        .expect("DCP register base");
    let size = b
        .value_u64(&alloc::format!("{name}-size"))
        .expect("DCP register size");
    let memory = sys::mem_physical(b.handle(name).expect("DCP register authority"), base, size)
        .expect("DCP register memory");
    sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).expect("DCP register mapping")
}
fn pause() {
    dross_rt::thread::sleep(Duration::from_millis(1));
}

/// A DMA buffer the DCP shares, accessed with volatile bytes.
struct Shared<'a>(&'a DmaBuffer);
impl afk::Shared for Shared<'_> {
    fn len(&self) -> usize {
        self.0.len
    }
    fn read(&self, offset: usize, out: &mut [u8]) {
        assert!(offset + out.len() <= self.0.len);
        for (i, byte) in out.iter_mut().enumerate() {
            // SAFETY: inside this buffer's live CPU mapping.
            *byte = unsafe { ((self.0.ptr as usize + offset + i) as *const u8).read_volatile() };
        }
    }
    fn write(&mut self, offset: usize, data: &[u8]) {
        assert!(offset + data.len() <= self.0.len);
        for (i, &byte) in data.iter().enumerate() {
            // SAFETY: inside this buffer's live CPU mapping.
            unsafe { ((self.0.ptr as usize + offset + i) as *mut u8).write_volatile(byte) };
        }
    }
    fn fence(&mut self) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        io::device_fence();
    }
}

struct Dcp {
    rt: Rtkit,
    /// Words for the IOMFB endpoint, in arrival order.
    iomfb: alloc::collections::VecDeque<u64>,
    ep: afk::Endpoint,
    ring: Option<DmaBuffer>,
    channel: u32,
    tx: Option<DmaBuffer>,
    rx: Option<DmaBuffer>,
}
type Result<T> = core::result::Result<T, &'static str>;

impl Dcp {
    /// Handle mailbox traffic once: RTKit management and buffers, then endpoint 0x23.
    fn pump(&mut self) -> Result<()> {
        self.rt.work();
        while let Some((ep, message)) = self.rt.receive() {
            if ep == apple_dcp::iomfb::ENDPOINT {
                self.iomfb.push_back(message);
                continue;
            }
            if ep != EP {
                println!("dcp: endpoint {ep:#x} message {message:#x} ignored");
                continue;
            }
            let action = {
                let shared = self.ring.as_ref().map(Shared);
                self.ep
                    .handle(message, shared.as_ref())
                    .map_err(|_| "AFK bring-up message")?
            };
            match action {
                afk::Action::Allocate { bytes } => {
                    let buffer = self.rt.allocate(bytes, dma::READ | dma::WRITE);
                    let reply = self
                        .ep
                        .buffer_ready(buffer.iova)
                        .map_err(|_| "AFK buffer address")?;
                    println!("dcp: AFK buffer {bytes} bytes at {:#x}", buffer.iova);
                    self.ring = Some(buffer);
                    self.rt.send(EP, reply);
                }
                afk::Action::Send(word) => self.rt.send(EP, word),
                _ => {}
            }
        }
        Ok(())
    }
    /// The next received EPIC entry: (channel, type, bytes).
    fn next(&mut self, deadline: u64) -> Result<(u32, u32, Vec<u8>)> {
        loop {
            self.pump()?;
            if let (Some((_, rx)), Some(ring)) = (self.ep.rings(), self.ring.as_ref()) {
                let mut shared = Shared(ring);
                if let Some(entry) = rx.peek(&mut shared).map_err(|_| "AFK receive ring")? {
                    let mut bytes = alloc::vec![0; entry.len];
                    afk::Shared::read(&shared, entry.offset, &mut bytes);
                    rx.ack(&mut shared, &entry)
                        .map_err(|_| "AFK receive acknowledge")?;
                    return Ok((entry.channel, entry.kind, bytes));
                }
            }
            if sys::clock() > deadline {
                return Err("DCP did not answer in time");
            }
            pause();
        }
    }
    fn transmit(&mut self, kind: u32, data: &[u8]) -> Result<()> {
        let (tx, _) = self.ep.rings().ok_or("AFK not started")?;
        let ring = self.ring.as_ref().ok_or("AFK buffer")?;
        let wptr = tx
            .push(&mut Shared(ring), self.channel, kind, data)
            .map_err(|_| "AFK transmit ring")?;
        self.rt.send(EP, afk::send(wptr));
        Ok(())
    }
    /// Send one iBoot command and return its response payload.
    fn command(&mut self, op: iboot::Op, payload: &[u8]) -> Result<Vec<u8>> {
        let (tx, rx) = (self.tx.as_ref().unwrap(), self.rx.as_ref().unwrap());
        let mut frame = [0u8; 256];
        let len = iboot::encode(op, payload, &mut frame).map_err(|_| "command size")?;
        afk::Shared::write(&mut Shared(tx), 0, &frame[..len]);
        let message = afk::command(
            self.ep.next_seq(),
            iboot::SUBTYPE,
            (tx.iova, len as u32),
            (rx.iova, iboot::BUFFER as u32),
        );
        self.transmit(afk::COMMAND, &message)?;
        let deadline = sys::after_ms(1000);
        loop {
            let (_, kind, bytes) = self.next(deadline)?;
            let Ok(epic) = afk::parse(&bytes) else {
                continue;
            };
            if kind != afk::REPLY || epic.category != afk::CAT_REPLY || epic.kind != iboot::SUBTYPE
            {
                println!(
                    "dcp: skipped type {kind} category {:#x} kind {:#x}",
                    epic.category, epic.kind
                );
                continue;
            }
            let reply = afk::reply(&epic).map_err(|_| "command reply")?;
            if reply.retcode != 0 {
                println!("dcp: {op:?} returned {:#x}", reply.retcode);
                return Err("DCP refused the command");
            }
            let rx = self.rx.as_ref().unwrap();
            let len = (reply.rx_len as usize).min(rx.len);
            let mut bytes = alloc::vec![0; len];
            afk::Shared::read(&Shared(rx), 0, &mut bytes);
            return iboot::response(&bytes, len)
                .map(|p| p.to_vec())
                .map_err(|_| "response");
        }
    }
}

fn run(b: &Bootstrap) -> Result<()> {
    let asc = map(b, "asc");
    let mailbox = map(b, "mailbox");
    if io::read32(asc + 0x44) & 16 == 0 {
        return Err("DCP is not running; there is no session to adopt");
    }
    let space = DmaSpace::platform_at(
        b.handle("dma").ok_or("DCP DMA authority")?,
        b.value_u64("device").ok_or("DCP DMA group")?,
        16384,
        b.value_u64("iova").ok_or("DCP IOVA window")?,
    )
    .map_err(|_| "DCP DART adoption")?;
    // iBoot already gave the running DCP some buffers. As in m1n1, accept a
    // pre-allocated address without replying; this service never touches them.
    let mut rt = Rtkit::new(mailbox, Some(space), (0, u64::MAX));
    // The DCP's own log explains its failures (a firmware crash otherwise says nothing).
    rt.syslog = true;
    let mut dcp = Dcp {
        rt,
        iomfb: alloc::collections::VecDeque::new(),
        ep: afk::Endpoint::new(),
        ring: None,
        channel: 0,
        tx: None,
        rx: None,
    };

    dcp.rt.send(0, (6 << 52) | 0x220);
    let until = sys::after_ms(5000);
    while dcp.rt.ap != 0x20 || dcp.rt.iop != 0x20 {
        if sys::clock() > until {
            return Err("RTKit wake timed out");
        }
        dcp.pump()?;
        pause();
    }
    println!("dcp: RTKit awake");
    if b.value_u64("iomfb") == Some(1) {
        return run_iomfb(&mut dcp, b);
    }
    dcp.rt.send(0, (5 << 52) | ((EP as u64) << 32) | 2);
    dcp.rt.send(EP, afk::init());
    let until = sys::after_ms(2000);
    while !dcp.ep.started() {
        if sys::clock() > until {
            return Err("AFK endpoint start timed out");
        }
        dcp.pump()?;
        pause();
    }
    println!("dcp: iBoot endpoint started");
    let until = sys::after_ms(2000);
    loop {
        let (channel, kind, bytes) = dcp.next(until)?;
        let Ok(epic) = afk::parse(&bytes) else {
            continue;
        };
        if kind != afk::NOTIFY && kind != afk::REPLY {
            continue;
        }
        match afk::announced_service(&epic) {
            Ok(service) if service == iboot::SERVICE => {
                dcp.channel = channel;
                break;
            }
            Ok(service) => println!(
                "dcp: other service on channel {channel}: {:?}",
                core::str::from_utf8(service)
            ),
            Err(_) => {}
        }
    }
    println!("dcp: disp0-service on channel {}", dcp.channel);
    dcp.tx = Some(dcp.rt.allocate(iboot::BUFFER, dma::READ));
    dcp.rx = Some(dcp.rt.allocate(iboot::BUFFER, dma::READ | dma::WRITE));

    let hpd = iboot::hpd(&dcp.command(iboot::Op::GetHpd, &[])?).map_err(|_| "hot-plug reply")?;
    println!(
        "dcp: panel connected={} timing-modes={} color-modes={}",
        hpd.connected, hpd.timing_modes, hpd.color_modes
    );
    let timings = dcp.command(iboot::Op::GetTimingModes, &[])?;
    for mode in iboot::timing_modes(&timings).map_err(|_| "timing modes")? {
        println!(
            "dcp: timing valid={} {}x{} fps-raw={:#x}",
            mode.valid, mode.width, mode.height, mode.fps
        );
    }
    let colors = dcp.command(iboot::Op::GetColorModes, &[])?;
    for mode in iboot::color_modes(&colors).map_err(|_| "color modes")? {
        println!(
            "dcp: color valid={} colorimetry={} eotf={} encoding={} bpp={}",
            mode.valid, mode.colorimetry, mode.eotf, mode.encoding, mode.bpp
        );
    }
    if let Some(ms) = b.value_u64("blank-ms").filter(|&ms| ms > 0 && ms <= 10_000) {
        dcp.command(iboot::Op::SetPower, &[0])?;
        println!("dcp: panel off for {ms} ms");
        dross_rt::thread::sleep(Duration::from_millis(ms));
        dcp.command(iboot::Op::SetPower, &[1])?;
        println!("dcp: panel on");
    }
    let mode = iboot::timing_modes(&timings)
        .map_err(|_| "timing modes")?
        .find(|m| m.valid != 0)
        .ok_or("no valid timing mode")?;
    // The raw rate is 16.16 fixed point, as m1n1's swap delay reads it.
    let period = if mode.fps >> 16 >= 24 {
        (1_000_000_000u64 << 16) / mode.fps as u64
    } else {
        16_666_667
    };
    // The window server draws at the firmware framebuffer's size, which on
    // J413 leaves out the rows beside the notch; the panel mode may not.
    let boot = Boot::from(b);
    let (width, height) = boot.as_ref().map_or((mode.width, mode.height), |boot| {
        (boot.layer.width, boot.layer.height)
    });
    let mut out = Output {
        surface: None,
        boot,
        session: scanout::Session::default(),
        width,
        height,
        period,
        shown_at: 0,
        iomfb: None,
        brightness: None,
        panel_height: height,
        cleared: false,
    };
    if out.boot.is_none() {
        println!("dcp: no firmware surface to restore; scanout stays with the firmware");
    }
    if let Some(ms) = b
        .value_u64("scanout-ms")
        .filter(|&ms| ms > 0 && ms <= 10_000)
    {
        test_pattern(&mut dcp, b, &mut out, ms)?;
    }
    serve_forever(&mut dcp, b, &mut out)
}

/// Drive the panel through the IOMFB endpoint: modes, swaps with completion,
/// and the backlight.
fn run_iomfb(dcp: &mut Dcp, b: &Bootstrap) -> Result<()> {
    let display = iomfb::Iomfb::start(dcp, b)?;
    let mode = *apple_dcp::dict::best(&display.modes).ok_or("no panel mode")?;
    let boot = Boot::from(b);
    let (width, height) = boot.as_ref().map_or((mode.width, mode.height), |boot| {
        (boot.layer.width, boot.layer.height)
    });
    let period = if mode.refresh >> 16 >= 24 {
        (1_000_000_000u64 << 16) / mode.refresh as u64
    } else {
        16_666_667
    };
    let brightness = b
        .value_u64("brightness")
        .filter(|&level| level <= apple_dcp::iomfb::backlight::MAX as u64)
        .map(|level| apple_dcp::iomfb::backlight::dac(level as u32));
    let mut out = Output {
        surface: None,
        boot,
        session: scanout::Session::default(),
        width,
        height,
        period,
        shown_at: 0,
        iomfb: Some(display),
        brightness,
        panel_height: mode.height,
        cleared: false,
    };
    if out.boot.is_none() {
        println!("dcp: no firmware surface to restore; scanout stays with the firmware");
    }
    if let Some(ms) = b
        .value_u64("scanout-ms")
        .filter(|&ms| ms > 0 && ms <= 10_000)
    {
        test_pattern(dcp, b, &mut out, ms)?;
    }
    serve_forever(dcp, b, &mut out)
}

/// Serve the window server's scanout channel, if there is one, for as long as
/// the service lives, keeping the DCP session and its buffers.
fn serve_forever(dcp: &mut Dcp, b: &Bootstrap, out: &mut Output) -> Result<()> {
    println!("dcp: ready");
    // Init may hold the window server until scanout is served: its acquire
    // waits only 2 s, and starting the DCP can take longer.
    if let Some(ready) = b.handle("ready") {
        let _ = sys::channel_write(ready, b"ready", &[]);
    }
    let mut channel = b.handle("scanout");
    let mut view = b.handle("view");
    loop {
        out.pump(dcp)?;
        if let Some(ch) = view {
            if !serve_view(out, ch) {
                let _ = sys::close(ch);
                view = None;
            }
        }
        match channel {
            Some(ch) => {
                if !serve(dcp, b, out, ch)? {
                    let _ = sys::close(ch);
                    channel = None;
                }
            }
            None => dross_rt::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// The firmware's own surface: what the display shows again when a compositor lets go.
struct Boot {
    layer: iboot::Layer,
}
impl Boot {
    fn from(b: &Bootstrap) -> Option<Self> {
        let iova = b.value_u64("boot-surface").filter(|&iova| iova != 0)?;
        let width = u32::try_from(b.value_u64("display-width")?).ok()?;
        let height = u32::try_from(b.value_u64("display-height")?).ok()?;
        let stride = u32::try_from(b.value_u64("display-stride")?)
            .ok()?
            .checked_mul(4)?;
        let format = match b.value("display-format")? {
            "x2r10g10b10" => iboot::format::W30R,
            "bgr" => iboot::format::BGRA,
            _ => return None,
        };
        Some(Self {
            layer: iboot::Layer::planar(iova, stride, width, height, format),
        })
    }
}

/// One buffer the compositor draws into, at the same device address in the
/// DCP's and the display pipe's DARTs, as m1n1 maps its framebuffer.
struct Surface {
    buffer: DmaBuffer,
}

struct Output {
    surface: Option<Surface>,
    boot: Option<Boot>,
    session: scanout::Session,
    width: u32,
    height: u32,
    /// One refresh, in nanoseconds.
    period: u64,
    shown_at: u64,
    /// Swaps through IOMFB instead of iBoot's SetSurface.
    iomfb: Option<iomfb::Iomfb>,
    /// A backlight DAC value for the next swap.
    brightness: Option<u32>,
    /// The panel mode's height; surfaces sit at its bottom, below the notch.
    panel_height: u32,
    /// Whether the first IOMFB swap has cleared the other surfaces.
    cleared: bool,
}
impl Output {
    fn layer(&self) -> Option<iboot::Layer> {
        let surface = self.surface.as_ref()?;
        Some(iboot::Layer::planar(
            surface.buffer.iova,
            self.width * 4,
            self.width,
            self.height,
            iboot::format::BGRA,
        ))
    }
    fn surface(&mut self, dcp: &mut Dcp, b: &Bootstrap) -> Result<&Surface> {
        if self.surface.is_none() {
            let bytes = self.width as usize * self.height as usize * 4;
            let buffer = dcp.rt.allocate(bytes, dma::READ);
            let domain = Handle(
                sys::raw(
                    dross_abi::sys::DMA_DOMAIN_CREATE,
                    [
                        b.handle("display-dma").ok_or("display DMA authority")?.0 as u64,
                        b.value_u64("display-device").ok_or("display DMA group")?,
                        0,
                        0,
                        0,
                        0,
                    ],
                )
                .map_err(|_| "display DART adoption")? as u32,
            );
            sys::dma_map(
                domain,
                buffer.mem,
                0,
                buffer.len as u64,
                buffer.iova,
                dma::READ,
            )
            .map_err(|_| "display DART mapping")?;
            println!(
                "dcp: surface {}x{} at {:#x}, {} bytes",
                self.width, self.height, buffer.iova, buffer.len
            );
            // The display may read this for as long as the service lives:
            // the domain and buffer are never released.
            self.surface = Some(Surface { buffer });
        }
        Ok(self.surface.as_ref().unwrap())
    }
    /// Show the shared surface if asked, then return at the next refresh.
    fn pump(&mut self, dcp: &mut Dcp) -> Result<()> {
        match &mut self.iomfb {
            Some(display) => display.pump(dcp),
            None => dcp.pump(),
        }
    }
    fn swap(&mut self, dcp: &mut Dcp, surface: apple_dcp::iomfb::Surface) -> Result<()> {
        let display = self.iomfb.as_mut().ok_or("no IOMFB")?;
        let start = sys::clock();
        let backlight = self.brightness.take();
        let id = display.swap(dcp, Some(&surface), !self.cleared, backlight)?;
        if !self.cleared || backlight.is_some() || id % 600 == 0 {
            println!(
                "dcp: swap {id} at {:#x} completed in {} us{}",
                surface.iova,
                (sys::clock() - start) / 1000,
                if backlight.is_some() {
                    ", backlight changed"
                } else {
                    ""
                }
            );
        }
        self.cleared = true;
        Ok(())
    }
    fn present(&mut self, dcp: &mut Dcp, show: bool) -> Result<()> {
        if self.iomfb.is_some() {
            // Every present is a swap; its completion paces the client.
            let iova = self.surface.as_ref().ok_or("no surface")?.buffer.iova;
            let surface = apple_dcp::iomfb::Surface {
                format: apple_dcp::iomfb::Format::Bgra,
                iova,
                width: self.width,
                height: self.height,
                stride: self.width * 4,
                x: 0,
                y: self.panel_height.saturating_sub(self.height),
            };
            let _ = show;
            return self.swap(dcp, surface);
        }
        if show {
            let layer = self.layer().ok_or("no surface")?;
            let start = sys::clock();
            dcp.command(iboot::Op::SetSurface, &iboot::surface(&layer))?;
            println!(
                "dcp: surface shown, SetSurface took {} us",
                (sys::clock() - start) / 1000
            );
            self.shown_at = sys::clock();
        }
        // A single surface is always on screen; pace presents to the refresh.
        let next = self.shown_at.saturating_add(self.period).max(sys::clock());
        dross_rt::thread::sleep_until(dross_rt::deadline::Deadline::at_monotonic_ns(next));
        self.shown_at = next;
        Ok(())
    }
    /// Put the firmware's surface back; ours stays mapped for the next owner.
    fn restore(&mut self, dcp: &mut Dcp) -> Result<()> {
        let layer = self.boot.as_ref().ok_or("no firmware surface")?.layer;
        if self.iomfb.is_some() {
            let surface = apple_dcp::iomfb::Surface {
                format: if layer.surface_format == iboot::format::W30R {
                    apple_dcp::iomfb::Format::W30r
                } else {
                    apple_dcp::iomfb::Format::Bgra
                },
                iova: layer.planes[0].addr,
                width: layer.width,
                height: layer.height,
                stride: layer.planes[0].stride,
                x: 0,
                y: self.panel_height.saturating_sub(layer.height),
            };
            self.swap(dcp, surface)?;
            println!("dcp: firmware surface restored");
            return Ok(());
        }
        dcp.command(iboot::Op::SetSurface, &iboot::surface(&layer))?;
        // As m1n1 does, let the swap complete before anyone reuses the old surface.
        dross_rt::thread::sleep(Duration::from_nanos(self.period + 1_000_000));
        println!("dcp: firmware surface restored");
        Ok(())
    }
}

/// Answer a pending request on the read-only view channel, if any, without
/// waiting: the shown surface, read-only, or ENODEV while no
/// compositor holds it. False once the viewer has gone.
fn serve_view(out: &Output, ch: Handle) -> bool {
    let mut bytes = [0u8; 16];
    let mut handles = [Handle(0); 4];
    let n = match sys::channel_read(ch, &mut bytes, &mut handles, sys::after_ms(0)) {
        Ok((n, nh)) => {
            for &h in &handles[..nh] {
                let _ = sys::close(h);
            }
            n
        }
        Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => return true,
        Err(_) => return false,
    };
    if !scanout::decode_view(&bytes[..n]) {
        let _ = sys::channel_write(ch, &scanout::status_reply(scanout::EINVAL), &[]);
        return true;
    }
    let shown = out
        .session
        .view()
        .and_then(|()| out.surface.as_ref().ok_or(scanout::ENODEV));
    let surface = match shown {
        Ok(surface) => surface,
        Err(status) => {
            let _ = sys::channel_write(ch, &scanout::status_reply(status), &[]);
            return true;
        }
    };
    // TRANSFER only so the channel can carry it; never WRITE or DUPLICATE.
    let rights = dross_abi::rights::READ | dross_abi::rights::MAP | dross_abi::rights::TRANSFER;
    let Ok(memory) = sys::dup(surface.buffer.mem, rights) else {
        let _ = sys::channel_write(ch, &scanout::status_reply(scanout::EIO), &[]);
        return true;
    };
    let info = scanout::Info {
        width: out.width,
        height: out.height,
        pitch: out.width,
        frame: out.session.frame(),
        bytes: surface.buffer.len as u64,
    };
    if sys::channel_write(ch, &scanout::acquire_reply(&info), &[memory]).is_err() {
        let _ = sys::close(memory);
    }
    true
}

/// Answer one request on the window server's scanout channel, waiting at most
/// 10 ms for it. False once the client has gone and the display is restored.
fn serve(dcp: &mut Dcp, b: &Bootstrap, out: &mut Output, ch: Handle) -> Result<bool> {
    let mut bytes = [0u8; 16];
    let mut handles = [Handle(0); 4];
    let request = match sys::channel_read(ch, &mut bytes, &mut handles, sys::after_ms(10)) {
        Ok((n, nh)) => {
            for &h in &handles[..nh] {
                let _ = sys::close(h);
            }
            scanout::decode(&bytes[..n])
        }
        Err(dross_rt::Error::TimedOut) => return Ok(true),
        Err(_) => {
            // The window server is gone. Never leave the screen on a surface nobody draws.
            if out.session.held() {
                let ok = out.restore(dcp).is_ok();
                out.session.released(ok);
                if !ok {
                    return Err("restore after the window server left");
                }
            }
            return Ok(false);
        }
    };
    let Some(request) = request else {
        let _ = sys::channel_write(ch, &scanout::status_reply(scanout::EINVAL), &[]);
        return Ok(true);
    };
    let step = match (out.session.step(request), &out.boot) {
        // Without a way back to the firmware surface, nobody gets the display.
        (scanout::Step::Acquire, None) => scanout::Step::Refuse(scanout::ENODEV),
        (step, _) => step,
    };
    match step {
        scanout::Step::Refuse(status) => {
            let reply: &[u8] = match request {
                scanout::Request::Present => {
                    &scanout::present_reply(status, out.session.frame())[..]
                }
                _ => &scanout::status_reply(status)[..],
            };
            let _ = sys::channel_write(ch, reply, &[]);
        }
        scanout::Step::Acquire => {
            let (memory, bytes) = match out.surface(dcp, b) {
                Ok(s) => (s.buffer.mem, s.buffer.len as u64),
                Err(error) => {
                    println!("dcp: {error}");
                    let _ = sys::channel_write(ch, &scanout::status_reply(scanout::EIO), &[]);
                    return Ok(true);
                }
            };
            // DUPLICATE lets the window server's GPU import the surface: the
            // GPU owner keeps its own handle while the surface is mapped.
            let rights = dross_abi::rights::READ
                | dross_abi::rights::WRITE
                | dross_abi::rights::MAP
                | dross_abi::rights::DUPLICATE
                | dross_abi::rights::TRANSFER;
            let memory = sys::dup(memory, rights).map_err(|_| "surface handle")?;
            let info = scanout::Info {
                width: out.width,
                height: out.height,
                pitch: out.width,
                frame: out.session.frame(),
                bytes,
            };
            if sys::channel_write(ch, &scanout::acquire_reply(&info), &[memory]).is_ok() {
                out.session.acquired();
                println!("dcp: scanout acquired");
            } else {
                let _ = sys::close(memory);
            }
        }
        scanout::Step::Present { show } => {
            let result = out.present(dcp, show);
            if let Err(error) = result {
                println!("dcp: present: {error}");
            }
            let reply = match out.session.presented(result.is_ok()) {
                Ok(frame) => scanout::present_reply(0, frame),
                Err(status) => scanout::present_reply(status, out.session.frame()),
            };
            let _ = sys::channel_write(ch, &reply, &[]);
        }
        scanout::Step::Release => {
            let result = out.restore(dcp);
            if let Err(error) = result {
                println!("dcp: restore: {error}");
            }
            let status = out.session.released(result.is_ok());
            let _ = sys::channel_write(ch, &scanout::status_reply(status), &[]);
        }
        scanout::Step::Released => {
            let _ = sys::channel_write(ch, &scanout::status_reply(0), &[]);
        }
    }
    Ok(true)
}

/// Write back what the CPU drew: the display pipe does not snoop CPU caches.
fn clean(at: u64, len: usize) {
    let ctr: u64;
    // SAFETY: CTR_EL0 is readable at EL0 (SCTLR_EL1.UCT).
    unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let line = 4u64 << (ctr >> 16 & 15);
    let mut address = at & !(line - 1);
    while address < at + len as u64 {
        // SAFETY: inside a live mapping; DC CVAC is permitted at EL0 (SCTLR_EL1.UCI).
        unsafe { core::arch::asm!("dc cvac, {}", in(reg) address) };
        address += line;
    }
    // SAFETY: a barrier only.
    unsafe { core::arch::asm!("dsb sy") };
}

/// Show 8-bit colour bars from our own surface for `ms`, then put the firmware
/// surface back: the scanout path a compositor uses, with no compositor.
fn test_pattern(dcp: &mut Dcp, b: &Bootstrap, out: &mut Output, ms: u64) -> Result<()> {
    if out.boot.is_none() {
        return Err("no firmware surface to restore after the test pattern");
    }
    let (width, height) = (out.width as usize, out.height as usize);
    let surface = out.surface(dcp, b)?;
    let (at, len) = (surface.buffer.ptr, surface.buffer.len);
    // Black, blue, green, cyan, red, magenta, yellow, white, in BGRA byte order.
    for y in 0..height {
        for x in 0..width {
            let bar = x * 8 / width;
            let c = |bit: usize| if bar & bit != 0 { 0xff } else { 0 };
            let pixel: u32 = 0xff00_0000 | (c(4) << 16) | (c(2) << 8) | c(1);
            // SAFETY: inside this buffer's live CPU mapping.
            unsafe { ((at as usize + (y * width + x) * 4) as *mut u32).write_volatile(pixel) };
        }
    }
    clean(at, len);
    out.session.acquired();
    let mut frames = 0;
    let until = sys::after_ms(ms);
    let start = sys::clock();
    while sys::clock() < until {
        let result = out.present(dcp, frames == 0);
        out.session
            .presented(result.is_ok())
            .map_err(|_| "test pattern present")?;
        frames += 1;
    }
    println!(
        "dcp: test pattern shown for {ms} ms, {frames} presents in {} us",
        (sys::clock() - start) / 1000
    );
    let restored = out.restore(dcp);
    out.session.released(restored.is_ok());
    restored
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("DCP bootstrap");
    match run(&b) {
        Ok(()) => 0,
        Err(error) => {
            println!("dcp: {error}");
            // Whatever the DCP was given stays mapped: it may still use it.
            loop {
                dross_rt::thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}
