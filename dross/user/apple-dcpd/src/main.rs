// SPDX-License-Identifier: GPL-2.0-or-later
//! Internal display service. Wakes the DCP that iBoot left running and drives
//! its IOMFB endpoint (iomfb.rs): modes, swaps that complete at the frame, and
//! the backlight. It serves the window server's scanout channel from one surface
//! the DCP scans out directly. References: Asahi Linux contributors, m1n1
//! cf37927d src/rtkit.c and src/dcp.c, and Asahi Linux drivers/gpu/drm/apple.
#![no_std]
#![no_main]
extern crate alloc;
use oscar_scanout as scanout;
use apple_rtkit::Rtkit;
use dross_abi::{dma, io, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    pci::{DmaBuffer, DmaSpace},
    println,
    service::{self, Service},
    sys,
};
dross_rt::main!(main);
mod iomfb;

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
impl apple_dcp::Shared for Shared<'_> {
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
    /// What wakes the service: the mailbox's recv-not-empty interrupt, where granted, and its request channels.
    event: Handle,
    irq: Option<Handle>,
    /// The interrupt fired and is masked until the inbox has been drained and it is acknowledged.
    fired: bool,
}
const CHANNEL_BIT: u64 = 1;
const MAILBOX_BIT: u64 = 2;
/// Without the interrupt the mailbox is polled this often while a reply is awaited, as before.
const POLL_NS: u64 = 100_000;
/// With it, an awaited reply is still looked for this often, in case a wakeup is missed.
const BACKSTOP_NS: u64 = 5_000_000;
type Result<T> = core::result::Result<T, &'static str>;

impl Dcp {
    fn new(rt: Rtkit, b: &Bootstrap) -> Self {
        let event = sys::notify_create().expect("DCP notification");
        // Level-triggered: the kernel masks it when it fires, until `pump` has drained the inbox and acknowledges it.
        let irq = b
            .handle("mailbox-irq")
            .zip(b.value_u64("mailbox-irq").and_then(|n| u32::try_from(n).ok()))
            .and_then(|(resource, source)| sys::irq_bind(resource, source, event, MAILBOX_BIT, 0).ok());
        // An earlier run may have stopped between a wakeup and its acknowledgement, leaving the line masked:
        // acknowledge once now. Level-triggered, it fires again at once if the inbox holds anything.
        if let Some(irq) = irq {
            let _ = sys::irq_ack(irq);
        }
        println!(
            "dcp: mailbox wakeups {}",
            if irq.is_some() { "by interrupt" } else { "by polling" }
        );
        Self {
            rt,
            iomfb: alloc::collections::VecDeque::new(),
            event,
            irq,
            fired: false,
        }
    }
    /// Handle mailbox traffic once: RTKit management and buffers here, IOMFB words queued.
    fn pump(&mut self) -> Result<()> {
        self.rt.work();
        while let Some((ep, message)) = self.rt.receive() {
            if ep == apple_dcp::iomfb::ENDPOINT {
                self.iomfb.push_back(message);
            } else {
                println!("dcp: endpoint {ep:#x} message {message:#x} ignored");
            }
        }
        // Acknowledge only once the inbox is drained, so a message that arrived meanwhile fires it again.
        if core::mem::take(&mut self.fired) {
            if let Some(irq) = self.irq {
                let _ = sys::irq_ack(irq);
            }
        }
        Ok(())
    }
    /// Sleep until the DCP or a client has something, or `until`. Without the interrupt, at most POLL_NS.
    fn idle(&mut self, until: u64) {
        let deadline = if self.irq.is_some() {
            until
        } else {
            until.min(sys::clock().saturating_add(POLL_NS))
        };
        if let Ok(bits) = sys::notify_wait(self.event, deadline) {
            self.fired |= bits & MAILBOX_BIT != 0;
        }
    }
}

/// Which handoff layout this build writes and reads.
const HANDOFF: u64 = 1;

fn run(b: &Bootstrap, service: &mut Service) -> Result<()> {
    let asc = map(b, "asc");
    let mailbox = map(b, "mailbox");
    if io::read32(asc + 0x44) & 16 == 0 {
        return Err("DCP is not running; there is no session to adopt");
    }
    if let Some(handoff) = service.handoff() {
        return resume(b, service, mailbox, &handoff);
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
    let mut dcp = Dcp::new(rt, b);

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
    run_iomfb(&mut dcp, b, service)
}

/// Carry on with the session an earlier run of this service handed over: the DCP is awake, IOMFB started and
/// in its mode, and the surface the window server draws into stays where it is.
fn resume(b: &Bootstrap, service: &Service, mailbox: u64, handoff: &service::Handoff) -> Result<()> {
    let mut r = service::Reader::new(handoff);
    if r.u64() != Some(HANDOFF) {
        return Err("a handoff from another build of apple-dcpd");
    }
    let next = r.u64().ok_or("short handoff")?;
    let domain = r.handle().ok_or("short handoff")?;
    let space = DmaSpace::adopt(domain, 16384, next).map_err(|_| "DCP DMA space from the handoff")?;
    let mut rt = Rtkit::new(mailbox, Some(space), (0, u64::MAX));
    rt.syslog = true;
    // Awake since the first run woke it.
    (rt.ap, rt.iop) = (0x20, 0x20);
    let mut dcp = Dcp::new(rt, b);
    let display = iomfb::Iomfb::resume(&mut r, b).ok_or("short IOMFB handoff")?;
    let surface = match r.u64().ok_or("short handoff")? {
        0 => None,
        _ => {
            let (iova, len) = (r.u64().ok_or("short handoff")?, r.u64().ok_or("short handoff")? as usize);
            let (memory, domain) = (r.handle().ok_or("short handoff")?, r.handle().ok_or("short handoff")?);
            let buffer = DmaBuffer::adopt(memory, domain, iova, len).map_err(|_| "surface mapping")?;
            Some(Surface { buffer, domain })
        }
    };
    let held = r.u64().ok_or("short handoff")? != 0;
    let frame = r.u64().ok_or("short handoff")? as u32;
    let cleared = r.u64().ok_or("short handoff")? != 0;
    if !r.done() {
        return Err("a handoff longer than this build reads");
    }
    let mode = display.modes[0];
    let mut out = output(b, display, &mode);
    (out.surface, out.session, out.cleared) = (surface, scanout::Session::resumed(held, frame), cleared);
    println!("dcp: resumed run {}: frame {frame}, scanout {}", service.start(), if held { "held" } else { "free" });
    serve_forever(&mut dcp, b, &mut out, service)
}

/// Answer powerd (powerd::participant): on a quiesce the panel goes black with its backlight off; on a resume
/// the shown surface and backlight come back. A failed quiesce is refused, which aborts the suspend. A dim (the
/// display's idle policy) lowers the backlight to a quarter, until the next resume or quiesce.
/// True if a request was read.
fn serve_power(dcp: &mut Dcp, out: &mut Output, ch: Handle) -> bool {
    use powerd::participant::{Kind, Reply, Request, Status, BYTES};
    let mut bytes = [0u8; BYTES + 1];
    let Ok((n, nh)) = sys::channel_read(ch, &mut bytes, &mut [], 0) else { return false };
    let Some(request) = Request::decode(&bytes[..n], nh, sys::clock()) else {
        println!("dcp: power request refused: not one powerd sends");
        return true;
    };
    let status = match request.kind {
        Kind::Quiesce if out.suspended.is_some() => Status::Done,
        Kind::Quiesce => {
            // Restore the level the panel had before any dim.
            let level = out.dimmed.unwrap_or_else(|| out.level());
            match out.display.swap(dcp, None, true, Some(apple_dcp::iomfb::backlight::dac(0))) {
                Ok(_) => {
                    out.dimmed = None;
                    out.suspended = Some(level);
                    println!("dcp: display off for suspend (backlight {level} to restore)");
                    Status::Done
                }
                Err(error) => {
                    println!("dcp: display off for suspend failed: {error}");
                    Status::Refused
                }
            }
        }
        Kind::Dim if out.suspended.is_some() || out.dimmed.is_some() => Status::Done,
        Kind::Dim => {
            let level = out.level();
            // Never to black: the dimmest level the panel still shows (levels below it are off).
            match out.relight(dcp, (level / 4).max(apple_dcp::brightness::DIMMEST)) {
                Ok(()) => {
                    out.dimmed = Some(level);
                    println!("dcp: dimmed from backlight {level}");
                    Status::Done
                }
                Err(error) => {
                    println!("dcp: dim failed: {error}");
                    Status::Refused
                }
            }
        }
        Kind::Resume if out.suspended.is_none() && out.dimmed.is_some() => {
            let level = out.dimmed.unwrap();
            match out.relight(dcp, level) {
                Ok(()) => {
                    out.dimmed = None;
                    println!("dcp: backlight {level} again");
                    Status::Done
                }
                Err(error) => {
                    println!("dcp: undim failed: {error}");
                    Status::Refused
                }
            }
        }
        Kind::Resume => match wake(dcp, out) {
            Ok(()) => Status::Done,
            Err(error) => {
                println!("dcp: display on after suspend failed: {error}");
                Status::Refused
            }
        },
    };
    let _ = sys::channel_write(ch, &Reply { status, epoch: request.epoch }.encode(), &[]);
    true
}

/// Light the panel after a suspend: the window server's surface if it holds scanout, else the firmware's.
fn wake(dcp: &mut Dcp, out: &mut Output) -> Result<()> {
    let Some(level) = out.suspended else { return Ok(()) };
    let result = out.relight(dcp, level);
    out.suspended = None;
    if result.is_ok() {
        println!("dcp: display on after suspend");
    }
    result
}

/// Answer settingsd's brightness request, if one is waiting (apple_dcp::brightness). A set is shown at once, and
/// lights a display dimmed for idle at the new value; while the display is off it is the value it comes back at,
/// answered without waiting for a swap.
/// True if a request was read.
fn serve_settings(dcp: &mut Dcp, out: &mut Output, ch: Handle) -> bool {
    use apple_dcp::brightness::{self as protocol, Request};
    let mut bytes = [0u8; protocol::REQUEST + 1];
    let mut handles = [Handle(0); 1];
    let Ok((n, nh)) = sys::channel_read(ch, &mut bytes, &mut handles, 0) else { return false };
    for &h in &handles[..nh] {
        let _ = sys::close(h);
    }
    let status = match protocol::decode(&bytes[..n], nh) {
        None => {
            println!("dcp: brightness request refused: not DBQ1 or DBS1 1..=100");
            protocol::EINVAL
        }
        Some(Request::Query) => {
            println!("dcp: brightness asked: {}%", protocol::percent(out.chosen()));
            protocol::DONE
        }
        Some(Request::Set(percent)) => {
            let level = protocol::level(percent);
            if out.suspended.is_some() {
                out.suspended = Some(level);
                println!("dcp: brightness {percent}% (backlight {level}) when the display is on again");
                protocol::DONE
            } else {
                match out.relight(dcp, level) {
                    Ok(()) => {
                        out.dimmed = None;
                        println!("dcp: brightness {percent}% (backlight {level})");
                        protocol::DONE
                    }
                    Err(error) => {
                        println!("dcp: brightness {percent}% failed: {error}");
                        protocol::EIO
                    }
                }
            }
        }
    };
    let _ = sys::channel_write(ch, &protocol::reply(status, protocol::percent(out.chosen())), &[]);
    true
}

/// Leave the running session to the next run: everything the DCP holds or uses goes over, untouched.
fn hand_over(dcp: &Dcp, out: &Output, service: &Service) -> Result<()> {
    let (domain, next) = dcp.rt.space().ok_or("no DCP DMA space")?;
    let mut w = service::Writer::default();
    w.u64(HANDOFF).u64(next).handle(domain);
    out.display.hand_over(&mut w);
    match &out.surface {
        Some(surface) => {
            w.u64(1).u64(surface.buffer.iova).u64(surface.buffer.len as u64);
            w.handle(surface.buffer.mem).handle(surface.domain);
        }
        None => {
            w.u64(0);
        }
    }
    w.u64(out.session.held() as u64).u64(out.session.frame() as u64).u64(out.cleared as u64);
    service.stopped(&w.bytes, &w.handles).map_err(|_| "handoff refused")?;
    println!("dcp: stopped; {} bytes and {} handles handed over", w.bytes.len(), w.handles.len());
    Ok(())
}

fn output(b: &Bootstrap, display: iomfb::Iomfb, mode: &apple_dcp::dict::Mode) -> Output {
    let boot = Boot::from(b);
    // The window server draws at the firmware framebuffer's size, which on
    // J413 leaves out the rows beside the notch; the panel mode does not.
    let (width, height) = boot.as_ref().map_or((mode.width, mode.height), |boot| {
        (boot.surface.width, boot.surface.height)
    });
    let brightness = b
        .value_u64("brightness")
        .filter(|&level| level <= apple_dcp::iomfb::backlight::MAX as u64)
        .map(|level| apple_dcp::iomfb::backlight::dac(level as u32));
    Output {
        surface: None,
        boot,
        session: scanout::Session::default(),
        width,
        height,
        display,
        brightness,
        panel_height: mode.height,
        cleared: false,
        suspended: None,
        dimmed: None,
    }
}

/// Drive the panel through the IOMFB endpoint: modes, swaps with completion,
/// and the backlight.
fn run_iomfb(dcp: &mut Dcp, b: &Bootstrap, service: &Service) -> Result<()> {
    let display = iomfb::Iomfb::start(dcp, b)?;
    let mode = *apple_dcp::dict::best(&display.modes).ok_or("no panel mode")?;
    let mut out = output(b, display, &mode);
    if out.boot.is_none() {
        println!("dcp: no firmware surface to restore; scanout stays with the firmware");
    }
    if let Some(ms) = b
        .value_u64("scanout-ms")
        .filter(|&ms| ms > 0 && ms <= 10_000)
    {
        test_pattern(dcp, b, &mut out, ms)?;
    }
    serve_forever(dcp, b, &mut out, service)
}

/// Serve the window server's scanout channel, if there is one, for as long as
/// the service lives, keeping the DCP session and its buffers.
fn serve_forever(dcp: &mut Dcp, b: &Bootstrap, out: &mut Output, service: &Service) -> Result<()> {
    println!("dcp: ready");
    // Init may hold the window server until scanout is served: its acquire
    // waits only 2 s, and starting the DCP can take longer.
    if let Some(ready) = b.handle("ready") {
        let _ = sys::channel_write(ready, b"ready", &[]);
    }
    let mut channel = b.handle("scanout");
    let mut view = b.handle("view");
    let power = b.handle("power-participant");
    let settings = b.handle("settings");
    // A request on any of them wakes the loop, as the mailbox does; each is read without waiting.
    // So does a stop request: the handoff starts at once instead of after the current sleep.
    for ch in [channel, view, power, settings, service.stop_channel()].into_iter().flatten() {
        let _ = sys::channel_bind(ch, dcp.event, CHANNEL_BIT);
    }
    // With the mailbox interrupt the loop sleeps until something arrives (bounded, in case a wakeup is missed);
    // polling, it looks every 10 ms as before.
    let idle_ns: u64 = if dcp.irq.is_some() { 50_000_000 } else { 10_000_000 };
    let mut stopping = false;
    loop {
        out.pump(dcp)?;
        let mut served = false;
        // Asked to stop: hand over once nothing of ours is in flight. Requests wait in their channels meanwhile.
        stopping |= service.stop_requested();
        if stopping && out.display.idle() && dcp.iomfb.is_empty() {
            // The next run starts awake: light the panel again first.
            if out.suspended.is_some() {
                let _ = wake(dcp, out);
            }
            if let Some(level) = out.dimmed.take() {
                let _ = out.relight(dcp, level);
            }
            return hand_over(dcp, out, service);
        }
        if let Some(ch) = power.filter(|_| !stopping) {
            served |= serve_power(dcp, out, ch);
        }
        if let Some(ch) = settings.filter(|_| !stopping) {
            served |= serve_settings(dcp, out, ch);
        }
        if stopping {
            dcp.idle(sys::clock().saturating_add(1_000_000));
            continue;
        }
        if let Some(ch) = view {
            if !serve_view(out, ch, &mut served) {
                let _ = sys::close(ch);
                view = None;
            }
        }
        if let Some(ch) = channel {
            if !serve(dcp, b, out, ch, &mut served)? {
                let _ = sys::close(ch);
                channel = None;
            }
        }
        // A channel may hold more than the one request a pass reads: look again at once.
        if !served {
            dcp.idle(sys::clock().saturating_add(idle_ns));
        }
    }
}

/// The firmware's own surface: what the display shows again when a compositor lets go.
struct Boot {
    surface: apple_dcp::iomfb::Surface,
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
            "x2r10g10b10" => apple_dcp::iomfb::Format::W30r,
            "bgr" => apple_dcp::iomfb::Format::Bgra,
            _ => return None,
        };
        // Placed at the bottom of the panel by the first swap that uses it.
        let surface = apple_dcp::iomfb::Surface {
            format,
            iova,
            width,
            height,
            stride,
            x: 0,
            y: 0,
        };
        Some(Self { surface })
    }
}

/// One buffer the compositor draws into, at the same device address in the
/// DCP's and the display pipe's DARTs, as m1n1 maps its framebuffer.
struct Surface {
    buffer: DmaBuffer,
    /// The display pipe's domain, which maps `buffer` for scanout.
    domain: Handle,
}

struct Output {
    surface: Option<Surface>,
    boot: Option<Boot>,
    session: scanout::Session,
    width: u32,
    height: u32,
    display: iomfb::Iomfb,
    /// A backlight DAC value for the next swap.
    brightness: Option<u32>,
    /// The panel mode's height; surfaces sit at its bottom, below the notch.
    panel_height: u32,
    /// Whether the first swap has cleared the other surfaces.
    cleared: bool,
    /// While powerd has the machine suspended (lid closed): the backlight level to restore. Presents are answered
    /// without a swap meanwhile, so the panel stays dark.
    suspended: Option<u32>,
    /// While the display's idle policy has it dimmed: the backlight level to restore.
    dimmed: Option<u32>,
}
impl Output {
    /// The backlight level (1 to backlight::MAX) the panel has now.
    fn level(&self) -> u32 {
        self.display.nits.map_or(apple_dcp::iomfb::backlight::MAX / 2, |nits| {
            (nits as u64 / self.display.scale.max(1)) as u32
        }).clamp(1, apple_dcp::iomfb::backlight::MAX)
    }
    /// The user's level: the panel's, or the one it comes back at while dimmed for idle or off.
    fn chosen(&self) -> u32 {
        self.suspended.or(self.dimmed).unwrap_or_else(|| self.level())
    }
    /// Set the backlight to `level` with a swap of what is shown: the window server's surface if it holds
    /// scanout, else the firmware's.
    fn relight(&mut self, dcp: &mut Dcp, level: u32) -> Result<()> {
        self.brightness = Some(apple_dcp::iomfb::backlight::dac(level));
        let result = if self.session.held() && self.surface.is_some() { self.present(dcp) } else { self.restore(dcp) };
        // The DCP reports its level once, at start (results/apple-m2/20261110-preflight/power-ab-e4ed3a921: none
        // after a dim's swap), so keep the one this swap set where its report goes. The handoff carries it, so a
        // restarted run (or an older build) starts from the user's level, not the firmware's.
        if result.is_ok() {
            self.display.nits = u32::try_from(level as u64 * self.display.scale.max(1)).ok();
        }
        result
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
            self.surface = Some(Surface { buffer, domain });
        }
        Ok(self.surface.as_ref().unwrap())
    }
    fn pump(&mut self, dcp: &mut Dcp) -> Result<()> {
        self.display.pump(dcp)
    }
    /// Show `surface` at the bottom of the panel (below the notch) and return
    /// once the DCP reports the swap complete: that completion paces the client.
    fn swap(&mut self, dcp: &mut Dcp, mut surface: apple_dcp::iomfb::Surface) -> Result<()> {
        surface.y = self.panel_height.saturating_sub(surface.height);
        let start = sys::clock();
        let backlight = self.brightness.take();
        let id = self
            .display
            .swap(dcp, Some(&surface), !self.cleared, backlight)?;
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
    /// Show the shared surface.
    fn present(&mut self, dcp: &mut Dcp) -> Result<()> {
        let iova = self.surface.as_ref().ok_or("no surface")?.buffer.iova;
        let surface = apple_dcp::iomfb::Surface {
            format: apple_dcp::iomfb::Format::Bgra,
            iova,
            width: self.width,
            height: self.height,
            stride: self.width * 4,
            x: 0,
            y: 0,
        };
        self.swap(dcp, surface)
    }
    /// Put the firmware's surface back; ours stays mapped for the next owner.
    fn restore(&mut self, dcp: &mut Dcp) -> Result<()> {
        let surface = self.boot.as_ref().ok_or("no firmware surface")?.surface;
        self.swap(dcp, surface)?;
        println!("dcp: firmware surface restored");
        Ok(())
    }
}

/// Answer a pending request on the read-only view channel, if any, without
/// waiting: the shown surface, read-only, or ENODEV while no
/// compositor holds it. False once the viewer has gone.
fn serve_view(out: &Output, ch: Handle, served: &mut bool) -> bool {
    let mut bytes = [0u8; 16];
    let mut handles = [Handle(0); 4];
    let n = match sys::channel_read(ch, &mut bytes, &mut handles, sys::after_ms(0)) {
        Ok((n, nh)) => {
            *served = true;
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

/// Answer one pending request on the window server's scanout channel, without waiting: the loop sleeps until one
/// arrives. False once the client has gone and the display is restored.
fn serve(dcp: &mut Dcp, b: &Bootstrap, out: &mut Output, ch: Handle, served: &mut bool) -> Result<bool> {
    let mut bytes = [0u8; 16];
    let mut handles = [Handle(0); 4];
    let request = match sys::channel_read(ch, &mut bytes, &mut handles, sys::after_ms(0)) {
        Ok((n, nh)) => {
            *served = true;
            for &h in &handles[..nh] {
                let _ = sys::close(h);
            }
            scanout::decode(&bytes[..n])
        }
        Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => return Ok(true),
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
        scanout::Step::Present => {
            let result = if out.suspended.is_some() { Ok(()) } else { out.present(dcp) };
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
        let result = out.present(dcp);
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
    let mut service = Service::from(&b);
    match run(&b, &mut service) {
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
