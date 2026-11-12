// SPDX-License-Identifier: GPL-2.0-or-later
//! Internal display service. Wakes the DCP that iBoot left running and drives
//! its iBoot display endpoint: hot-plug state, modes and panel power.
//! Protocol reference: Asahi Linux contributors, m1n1 cf37927d src/rtkit.c,
//! src/afk.c, src/dcp.c and src/dcp_iboot.c.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_dcp::{afk, iboot};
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
    let rt = Rtkit::new(mailbox, Some(space), (0, u64::MAX));
    let mut dcp = Dcp {
        rt,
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
    if let Some(ms) = b
        .value_u64("scanout-ms")
        .filter(|&ms| ms > 0 && ms <= 10_000)
    {
        let mode = iboot::timing_modes(&timings)
            .map_err(|_| "timing modes")?
            .find(|m| m.valid != 0)
            .ok_or("no valid timing mode")?;
        scanout(&mut dcp, b, mode.width, mode.height)?;
        println!("dcp: own surface shown for {ms} ms");
        dross_rt::thread::sleep(Duration::from_millis(ms));
    }
    println!("dcp: ready");
    // Keep the session and its buffers; later requests arrive here.
    loop {
        dcp.pump()?;
        dross_rt::thread::sleep(Duration::from_millis(10));
    }
}

/// Present a test pattern from a buffer this service owns. The display pipe
/// reads through its own DART, so the buffer gets the same device address in
/// both the DCP's and the display's domain, as m1n1 arranges.
fn scanout(dcp: &mut Dcp, b: &Bootstrap, width: u32, height: u32) -> Result<()> {
    let stride = width.checked_mul(4).ok_or("stride")?;
    let bytes = stride as usize * height as usize;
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
    // Eight vertical bars in 10-bit RGB: black, blue, green, cyan, red, magenta, yellow, white.
    for y in 0..height as usize {
        for x in 0..width as usize {
            let bar = x * 8 / width as usize;
            let c = |bit: usize| if bar & bit != 0 { 0x3ff } else { 0 };
            let pixel: u32 = (c(4) << 20) | (c(2) << 10) | c(1);
            // SAFETY: inside this buffer's live CPU mapping.
            unsafe {
                ((buffer.ptr as usize + y * stride as usize + x * 4) as *mut u32)
                    .write_volatile(pixel)
            };
        }
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    io::device_fence();
    let layer = iboot::Layer::planar(buffer.iova, stride, width, height, iboot::format::W30R);
    dcp.command(iboot::Op::SetSurface, &iboot::surface(&layer))?;
    println!("dcp: surface {width}x{height} at {:#x}", buffer.iova);
    // The DCP may scan this out for as long as it likes: keep it mapped.
    core::mem::forget(buffer);
    Ok(())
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
