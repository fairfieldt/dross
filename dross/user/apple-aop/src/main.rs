// SPDX-License-Identifier: GPL-2.0-only OR MIT
//! J413's always-on processor and the internal microphones behind it.
//! Sequence: Asahi Linux drivers/soc/apple/aop.rs and
//! sound/soc/apple/aop_audio.rs. Copyright The Asahi Linux Contributors.
//!
//! With a `services` broker-admin handle it serves `microphone` (capture, for
//! programs given microphone reach) and `microphone/state` (whether capture
//! runs, for the indicator); the microphones are powered only while a session
//! captures. `%mode=check` first captures `%ms` of audio (default 2000), prints levels and an
//! octave spectrum per microphone, and powers the microphones off again. The
//! samples are measured in place and overwritten; none are stored or sent.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, rc::Rc, string::String, vec::Vec};
use core::cell::RefCell;
use apple_aop::{Shared, admac as ad, afk, audio, bootargs, epic, level};
use apple_rtkit::Rtkit;
use audiod::capture::{self, server::Server};
use dross_abi::{dma, io, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{DmaBuffer, DmaSpace},
    println,
    service::{self, Service},
    sys,
};
dross_rt::main!(main);

type Result<T> = core::result::Result<T, String>;
macro_rules! fail {
    ($($arg:tt)*) => { return Err(alloc::format!($($arg)*)) };
}

fn pause() {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
}
fn w(base: u64, offset: u64, value: u32) {
    io::write32(base + offset, value);
    io::device_fence();
}
fn r(base: u64, offset: u64) -> u32 {
    io::device_fence();
    io::read32(base + offset)
}

struct Endpoint {
    buffer: Option<DmaBuffer>,
    rx: Option<afk::Ring>,
    tx: Option<afk::Ring>,
    started: bool,
}
impl Endpoint {
    fn shared(&self) -> Option<Shared> {
        // SAFETY: the buffer stays mapped for the process's life.
        self.buffer.as_ref().map(|b| unsafe { Shared::new(b.ptr as *mut u8, b.len) })
    }
}

/// Four periods of 1024 frames, recycled as each fills.
const PERIODS: u64 = 4;
const PERIOD_BYTES: u64 = 1024 * audio::FRAME_BYTES as u64;

struct Aop {
    rt: Rtkit,
    endpoints: Vec<Endpoint>,
    /// The `aop-audio` service's endpoint and channel.
    audio: Option<(u8, u32)>,
    services: Vec<String>,
    seq: u16,
    reply: Option<(u16, u32)>,
    cookie: u32,
    admac: u64,
    ring: Option<DmaBuffer>,
    period: Vec<u8>,
    done: u64,
    streaming: bool,
    verbose: bool,
}
impl Aop {
    fn work(&mut self) -> Result<()> {
        self.rt.work();
        while let Some((ep, message)) = self.rt.receive() {
            self.message(ep, message)?;
        }
        Ok(())
    }
    fn message(&mut self, ep: u8, message: u64) -> Result<()> {
        let Some(index) = ep.checked_sub(afk::FIRST_ENDPOINT).filter(|i| *i < afk::ENDPOINTS) else {
            fail!("message from unexpected endpoint {ep:#x}")
        };
        let index = index as usize;
        match afk::opcode(message) {
            afk::OP_INIT => self.rt.send(ep, afk::INIT_ACK),
            afk::OP_GET_BUF => {
                if self.endpoints[index].buffer.is_some() {
                    fail!("endpoint {ep:#x} asked for a second buffer")
                }
                let size = afk::buffer_size(message);
                if size == 0 || size > 1 << 20 {
                    fail!("endpoint {ep:#x} asked for {size} bytes")
                }
                let buffer = self.rt.allocate(size, dma::READ | dma::WRITE);
                // SAFETY: the new mapping, `len` bytes long.
                unsafe { core::ptr::write_bytes(buffer.ptr as *mut u8, 0, buffer.len) };
                io::dma_release();
                self.rt.send(ep, afk::GET_BUF_ACK | buffer.iova);
                self.endpoints[index].buffer = Some(buffer);
            }
            afk::OP_INIT_RX | afk::OP_INIT_TX => {
                let endpoint = &mut self.endpoints[index];
                let Some(shared) = endpoint.shared() else { fail!("endpoint {ep:#x} ring before its buffer") };
                io::dma_acquire();
                let ring = afk::Ring::parse(&shared, message).map_err(|e| alloc::format!("endpoint {ep:#x} ring: {e:?}"))?;
                let slot = if afk::opcode(message) == afk::OP_INIT_RX { &mut endpoint.rx } else { &mut endpoint.tx };
                if slot.replace(ring).is_some() {
                    fail!("endpoint {ep:#x} ring set twice")
                }
                if endpoint.rx.is_some() && endpoint.tx.is_some() {
                    self.rt.send(ep, afk::START);
                }
            }
            afk::OP_START_ACK => self.endpoints[index].started = true,
            afk::OP_INIT_UNK | afk::OP_SHUTDOWN_ACK => {}
            afk::OP_RECV => {
                let endpoint = &self.endpoints[index];
                let (Some(shared), Some(ring)) = (endpoint.shared(), endpoint.rx) else {
                    fail!("endpoint {ep:#x} data before its ring")
                };
                io::dma_acquire();
                let entries = ring.receive(&shared, 64).map_err(|e| alloc::format!("endpoint {ep:#x} receive: {e:?}"))?;
                io::dma_release();
                for (channel, _, payload) in entries {
                    self.entry(ep, channel, &payload);
                }
            }
            other => println!("aop: endpoint {ep:#x} sent unknown AFK message {other:#x}"),
        }
        Ok(())
    }
    fn entry(&mut self, ep: u8, channel: u32, payload: &[u8]) {
        let Ok(message) = epic::parse(payload) else {
            return println!("aop: endpoint {ep:#x} sent a short EPIC message");
        };
        match (message.category, message.subtype) {
            (epic::CATEGORY_REPORT, epic::SUBTYPE_STD_SERVICE) => {
                if let Ok((name, channel)) = epic::announce(message.data) {
                    if self.verbose {
                        println!("aop: service {name} on endpoint {ep:#x} channel {channel}");
                    }
                    if name == "aop-audio" {
                        self.audio = Some((ep, channel));
                    }
                    self.services.push(String::from(name));
                }
            }
            (epic::CATEGORY_REPLY, epic::SUBTYPE_RETCODE | epic::SUBTYPE_RETCODE_PAYLOAD | epic::SUBTYPE_STRING) => {
                if let Ok(code) = epic::retcode(message.data) {
                    self.reply = Some((message.tag, code));
                }
            }
            // Sensor reports and other services' traffic: not ours.
            _ => {
                let _ = channel;
            }
        }
    }
    /// One wrapped call to the audio service; its return code.
    fn call(&mut self, what: &str, data: &[u8]) -> Result<()> {
        let Some((ep, channel)) = self.audio else { fail!("no audio service") };
        let endpoint = &self.endpoints[(ep - afk::FIRST_ENDPOINT) as usize];
        let (Some(shared), Some(ring)) = (endpoint.shared(), endpoint.tx) else { fail!("audio endpoint has no transmit ring") };
        const TAG: u16 = 1;
        let header = epic::notify(self.seq, TAG, epic::SUBTYPE_WRAPPED_CALL, data.len() as u32);
        self.seq = self.seq.wrapping_add(1);
        self.reply = None;
        io::dma_acquire();
        let word = ring.send(&shared, channel, epic::TYPE_NOTIFY, &header, data).map_err(|e| alloc::format!("{what}: send {e:?}"))?;
        io::dma_release();
        self.rt.send(ep, word);
        let until = sys::after_ms(2000);
        loop {
            self.work()?;
            match self.reply.take() {
                Some((TAG, 0)) => return Ok(()),
                Some((TAG, code)) => fail!("{what}: firmware returned {code:#x}"),
                _ => {}
            }
            if sys::clock() >= until {
                fail!("{what}: no reply")
            }
            pause();
        }
    }
    fn power(&mut self, state: u32, flag: u32) -> Result<()> {
        self.cookie += 1;
        let name = state.to_be_bytes();
        let name = core::str::from_utf8(&name).unwrap_or("?");
        self.call(&alloc::format!("power '{name}'"), &audio::power(self.cookie, state, flag))
    }
    fn boot(&mut self, asc: u64) -> Result<()> {
        w(asc, 0x44, r(asc, 0x44) | 0x10);
        self.rt.send(0, (6 << 52) | 0x220);
        let until = sys::after_ms(5000);
        while self.rt.ap != 0x20 || self.rt.iop != 0x20 {
            if sys::clock() >= until {
                fail!("RTKit did not start (AP state {:#x}, AOP state {:#x})", self.rt.ap, self.rt.iop)
            }
            self.work()?;
            pause();
        }
        for index in 0..afk::ENDPOINTS {
            let ep = afk::FIRST_ENDPOINT + index;
            if self.rt.has_endpoint(ep) {
                self.rt.start_endpoint(ep);
                self.rt.send(ep, afk::INIT);
            }
        }
        let until = sys::after_ms(3000);
        // The audio service, with its endpoint's rings running.
        loop {
            self.work()?;
            if let Some((ep, _)) = self.audio {
                if self.endpoints[(ep - afk::FIRST_ENDPOINT) as usize].started {
                    return Ok(());
                }
            }
            if sys::clock() >= until {
                fail!("no aop-audio service; announced: {:?}", self.services)
            }
            pause();
        }
    }
    fn configure(&mut self) -> Result<()> {
        for (name, device) in [("pdm0", audio::PDM0), ("hpai", audio::HPAI), ("lpai", audio::LPAI)] {
            self.call(&alloc::format!("attach {name}"), &audio::attach(device))?;
        }
        self.call("channel configuration", &audio::channel_config())?;
        self.call("PDM configuration", &audio::pdm_config())?;
        self.call("decimator configuration", &audio::decimator_config())
    }
    /// Microphones on and streaming. On failure they are back off.
    fn start(&mut self) -> Result<()> {
        // IDLE powers the AOP's ADMAC; nothing is captured until ON.
        self.power(audio::IDLE, 0)?;
        let result = self.start_stream();
        if result.is_err() {
            self.stop();
        }
        result
    }
    fn start_stream(&mut self) -> Result<()> {
        let admac = self.admac;
        let ch = admac + ad::chan(ad::CHANNEL);
        if self.ring.is_none() {
            self.ring = Some(self.rt.allocate((PERIODS * PERIOD_BYTES) as usize, dma::READ | dma::WRITE));
        }
        let sram = r(admac, ad::RX_SRAM_SIZE);
        if self.verbose {
            println!("aop: ADMAC receive SRAM {sram} bytes, ring at {:#x}", self.ring.as_ref().unwrap().iova);
        }
        if sram < 2048 {
            fail!("ADMAC is not powered (receive SRAM {sram})")
        }
        w(admac, ad::RX_STOP, ad::start_bit(ad::CHANNEL));
        w(ch, ad::CARVEOUT, ad::CARVEOUT_VALUE);
        w(ch, ad::BUS_WIDTH, (r(ch, ad::BUS_WIDTH) & !0xff) | ad::BUS_WIDTH_VALUE);
        w(ch, ad::FIFOCTL, ad::FIFOCTL_VALUE);
        w(ch, ad::CTL, 1);
        w(ch, ad::CTL, 0);
        w(ch, ad::INTSTATUS, ad::DESC_DONE | ad::ERR);
        self.done = 0;
        for period in 0..PERIODS {
            self.submit(period);
        }
        self.power(audio::ON, 1)?;
        w(admac, ad::RX_START, ad::start_bit(ad::CHANNEL));
        self.streaming = true;
        Ok(())
    }
    fn submit(&self, period: u64) {
        let at = self.ring.as_ref().unwrap().iova + (period % PERIODS) * PERIOD_BYTES;
        for word in [at as u32, (at >> 32) as u32, PERIOD_BYTES as u32, ad::NOTIFY] {
            w(self.admac + ad::desc_write(ad::CHANNEL), 0, word);
        }
    }
    /// Microphones off, down through IDLE to OFF, and no audio left in the ring.
    fn stop(&mut self) {
        self.streaming = false;
        w(self.admac, ad::RX_STOP, ad::start_bit(ad::CHANNEL));
        for (state, flag) in [(audio::IDLE, 1), (audio::OFF, 0)] {
            if let Err(error) = self.power(state, flag) {
                println!("aop: {error}");
            }
        }
        if let Some(ring) = &self.ring {
            // SAFETY: the ring's own mapping.
            unsafe { core::ptr::write_bytes(ring.ptr as *mut u8, 0, ring.len) };
        }
    }
    /// Hands each finished period to `sink` and recycles it. Returns how many.
    fn pump(&mut self, sink: &mut dyn FnMut(&[u8])) -> Result<usize> {
        let ch = self.admac + ad::chan(ad::CHANNEL);
        let report = self.admac + ad::report_read(ad::CHANNEL);
        let mut periods = 0;
        while periods < PERIODS as usize {
            let state = r(ch, ad::REPORT_RING);
            if state & ad::REPORT_ERR != 0 || r(ch, ad::INTSTATUS) & ad::ERR != 0 {
                fail!("ADMAC error: report ring {state:#x}, status {:#x}", r(ch, ad::INTSTATUS))
            }
            if state & ad::REPORT_EMPTY != 0 {
                break;
            }
            for _ in 0..4 {
                r(report, 0);
            }
            w(ch, ad::INTSTATUS, ad::DESC_DONE);
            io::dma_acquire();
            let ring = self.ring.as_ref().unwrap();
            let at = ((self.done % PERIODS) * PERIOD_BYTES) as usize;
            for (i, byte) in self.period.iter_mut().enumerate() {
                // SAFETY: inside the ring's mapping.
                *byte = unsafe { ((ring.ptr as usize + at + i) as *const u8).read_volatile() };
            }
            sink(&self.period);
            self.period.fill(0);
            self.submit(self.done);
            self.done += 1;
            periods += 1;
        }
        Ok(periods)
    }
    /// Captures `ms` of audio into `meter`. The microphones are on only inside this call.
    fn capture(&mut self, ms: u64, meter: &mut level::Meter) -> Result<()> {
        self.start()?;
        let frames = ms * audio::RATE as u64 / 1000;
        let until = sys::after_ms(ms + 1000);
        let mut result = Ok(());
        while meter.frames() < frames && result.is_ok() {
            result = self.work().and_then(|()| {
                self.pump(&mut |period| {
                    let wanted = ((frames - meter.frames()) as usize * audio::FRAME_BYTES).min(period.len());
                    meter.add(&period[..wanted]);
                })
            }).map(|_| ());
            if sys::clock() >= until {
                result = Err(alloc::format!("capture stalled after {} of {frames} frames", meter.frames()));
            }
            pause();
        }
        self.stop();
        result
    }
}

/// Serves capture for the machine's life: the microphones are on exactly while a session captures.
/// Returns when init asks this run to stop.
fn serve(aop: &mut Aop, service: &mut Server, supervisor: &Service) {
    let mut samples = Vec::new();
    let mut failed = false;
    loop {
        if supervisor.stop_requested() {
            return;
        }
        service.poll();
        let wanted = service.captures.capturing() > 0;
        if wanted && !aop.streaming {
            match aop.start() {
                Ok(()) => println!("mic: on ({} capturing)", service.captures.capturing()),
                Err(error) => {
                    println!("mic: not started: {error}");
                    service.captures.stop_all();
                }
            }
        } else if !wanted && aop.streaming {
            aop.stop();
            println!("mic: off");
        }
        let result = aop.work().and_then(|()| {
            if !aop.streaming {
                return Ok(0);
            }
            aop.pump(&mut |period| {
                samples.clear();
                samples.extend(period.chunks_exact(4).map(|s| capture::s16(f32::from_le_bytes(s.try_into().unwrap()))));
                service.captures.push(&samples);
                samples.fill(0);
            })
        });
        if let Err(error) = result {
            if !failed {
                println!("mic: stopped: {error}");
            }
            failed = true;
            if aop.streaming {
                aop.stop();
            }
            service.captures.stop_all();
        }
        service.watches();
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(if aop.streaming { 5 } else { 20 }));
    }
}

fn report(meter: &level::Meter, elapsed_ms: u64) {
    let total = meter.frames() * audio::CHANNELS as u64;
    println!(
        "mic: {} frames at {} Hz in {elapsed_ms} ms, {} microphones; {} of {total} samples implausible, {} exactly zero",
        meter.frames(),
        audio::RATE,
        audio::CHANNELS,
        meter.implausible,
        meter.zeros
    );
    for c in 0..audio::CHANNELS {
        let s = meter.channel(c);
        println!("mic {c}: rms {:.1} dBFS, peak {:.1} dBFS, mean {:.6}", s.rms_db, s.peak_db, s.mean);
        let mut line = String::new();
        for (hz, db) in level::BANDS.iter().zip(s.bands_db) {
            line.push_str(&alloc::format!(" {hz}:{db:.0}"));
        }
        println!("mic {c}: 10 Hz bins, dBFS at Hz{line}");
    }
}

/// Every DMA buffer this owner has made: memory, device address and length. A restart hands all of them to
/// the next run with the domain, because the AOP keeps using them.
type Ledger = Rc<RefCell<Vec<(Handle, u64, usize)>>>;
struct Tracked {
    space: DmaSpace,
    ledger: Ledger,
}
impl apple_rtkit::DmaAllocator for Tracked {
    fn allocate(&mut self, bytes: usize, access: u64) -> sys::Result<DmaBuffer> {
        let buffer = self.space.alloc_with(bytes, access)?;
        self.ledger.borrow_mut().push((buffer.mem, buffer.iova, buffer.len));
        Ok(buffer)
    }
    fn space(&self) -> Option<(Handle, u64)> {
        Some((self.space.domain(), self.space.next()))
    }
}

/// "AOPH", version 1.
const HANDOFF: u64 = 0x0001_4850_4f41;

/// Leaves the running AOP to the next run. A halted AOP does not start again (not from the memory it left,
/// and not from its memory as iBoot loaded it: results/apple-m2/mic/run-4), so a restart never stops it: the
/// microphones go off, and the RTKit session, the endpoints' rings and every buffer go over as they are.
fn hand_over(aop: &mut Aop, ledger: &Ledger, server: Option<&Server>, supervisor: &Service) -> Result<()> {
    if aop.streaming {
        aop.stop();
    }
    let stopped = sys::clock();
    let until = sys::after_ms(200);
    loop {
        aop.work()?;
        if !aop.rt.has_queued() || sys::clock() >= until {
            break;
        }
    }
    let Some((domain, next)) = aop.rt.space() else { fail!("no DMA space to hand over") };
    let mut w = service::Writer::default();
    w.u64(HANDOFF).u64(next).handle(domain);
    let buffers = ledger.borrow();
    w.u64(buffers.len() as u64);
    for &(memory, iova, len) in buffers.iter() {
        w.u64(iova).u64(len as u64).handle(memory);
    }
    if !aop.rt.hand_over(&mut w) {
        fail!("messages from the AOP were still queued")
    }
    for endpoint in &aop.endpoints {
        w.u64(endpoint.buffer.as_ref().map_or(0, |buffer| buffer.iova)).u64(endpoint.started as u64);
        for ring in [endpoint.rx, endpoint.tx] {
            match ring {
                Some(ring) => {
                    let [offset, block, size] = ring.words();
                    w.u64(1).u64(offset).u64(block).u64(size)
                }
                None => w.u64(0),
            };
        }
    }
    let (ep, channel) = aop.audio.unwrap_or((0, 0));
    w.u64(ep as u64).u64(channel as u64).u64(aop.seq as u64).u64(aop.cookie as u64);
    w.u64(aop.ring.as_ref().map_or(0, |ring| ring.iova));
    // The capture services' channels and every program's open endpoint, and when the microphones went off.
    w.u64(stopped).u64(server.is_some() as u64);
    if let Some(server) = server {
        server.hand_over(&mut w);
    }
    supervisor.stopped(&w.bytes, &w.handles).map_err(|e| alloc::format!("handoff refused: {e:?}"))?;
    println!("aop: stopped; the running AOP and {} buffers handed over", buffers.len());
    Ok(())
}

/// The running AOP an earlier run handed over. None if the handoff is not one this build reads.
fn take_over(handoff: &service::Handoff, mailbox: u64, admac: u64, verbose: bool) -> Option<(Aop, Ledger, Option<(Server, u64)>)> {
    let mut r = service::Reader::new(handoff);
    if r.u64()? != HANDOFF {
        return None;
    }
    let next = r.u64()?;
    let domain = r.handle()?;
    let ledger: Ledger = Rc::new(RefCell::new(Vec::new()));
    let mut buffers = Vec::new();
    for _ in 0..r.u64()? {
        let (iova, len) = (r.u64()?, usize::try_from(r.u64()?).ok()?);
        let memory = r.handle()?;
        buffers.push(DmaBuffer::adopt(memory, domain, iova, len).ok()?);
        ledger.borrow_mut().push((memory, iova, len));
    }
    let find = |iova: u64| buffers.iter().find(|buffer| buffer.iova == iova).map(DmaBuffer::view);
    let space = DmaSpace::adopt(domain, 16384, next).ok()?;
    let allocator = Tracked { space, ledger: ledger.clone() };
    let mut rt = Rtkit::resume_owned(mailbox, Some(Box::new(allocator)), (0, 0), &mut r, |iova, len| find(iova).filter(|buffer| buffer.len == len))?;
    rt.syslog = verbose;
    let mut endpoints = Vec::new();
    for _ in 0..afk::ENDPOINTS {
        let (iova, started) = (r.u64()?, r.u64()? != 0);
        let buffer = if iova == 0 { None } else { Some(find(iova)?) };
        // SAFETY: the buffer stays mapped for the process's life.
        let shared = buffer.as_ref().map(|b| unsafe { Shared::new(b.ptr as *mut u8, b.len) });
        let mut rings = [None, None];
        for ring in &mut rings {
            if r.u64()? != 0 {
                let words = [r.u64()?, r.u64()?, r.u64()?];
                *ring = Some(afk::Ring::from_words(shared.as_ref()?, words).ok()?);
            }
        }
        endpoints.push(Endpoint { buffer, rx: rings[0], tx: rings[1], started });
    }
    let (ep, channel) = (u8::try_from(r.u64()?).ok()?, u32::try_from(r.u64()?).ok()?);
    let (seq, cookie) = (r.u64()? as u16, r.u64()? as u32);
    let ring = match r.u64()? {
        0 => None,
        iova => Some(find(iova)?),
    };
    let stopped = r.u64()?;
    let server = match r.u64()? {
        0 => None,
        _ => Some((Server::resume(&mut r, audio::CHANNELS)?, stopped)),
    };
    if !r.done() {
        return None;
    }
    let aop = Aop {
        rt,
        endpoints,
        audio: (ep != 0).then_some((ep, channel)),
        services: Vec::new(),
        seq,
        reply: None,
        cookie,
        admac,
        ring,
        period: alloc::vec![0; PERIOD_BYTES as usize],
        done: 0,
        streaming: false,
        verbose,
    };
    Some((aop, ledger, server))
}

/// Boot arguments, patched in the AOP's SRAM before it starts.
fn patch_bootargs(nub: u64, nub_size: u64, verbose: bool) -> Result<()> {
    let (offset, size) = (r(nub, bootargs::OFFSET) as u64, r(nub, bootargs::SIZE) as usize);
    if size == 0 || size > bootargs::MAX || offset + size as u64 > nub_size {
        fail!("boot arguments at {offset:#x}+{size:#x} are outside the AOP's memory")
    }
    let mut blob: Vec<u8> = (0..size as u64).map(|i| io::read8(nub + offset + i)).collect();
    if verbose {
        let keys: Vec<String> = bootargs::keys(&blob).iter().map(|(k, n)| alloc::format!("{}:{n}", String::from_utf8_lossy(k))).collect();
        println!("aop: boot arguments at {offset:#x}, {size} bytes: {}", keys.join(" "));
    }
    let found = bootargs::patch(&mut blob, &bootargs::T8112).map_err(|e| alloc::format!("boot arguments: {e:?}"))?;
    if found != bootargs::T8112.len() {
        fail!("boot arguments: {found} of {} keys present", bootargs::T8112.len())
    }
    for (i, byte) in blob.iter().enumerate() {
        io::write8(nub + offset + i as u64, *byte);
    }
    io::device_fence();

    Ok(())
}

fn run(boot: &Bootstrap) -> Result<()> {
    let Some(hardware) = boot.handle("hardware") else { fail!("no hardware grant") };
    let Ok(d) = Bootstrap::read(hardware) else { fail!("hardware descriptor unreadable") };
    if d.value("profile") != Some("j413-aop-v1") {
        fail!("unknown hardware profile")
    }
    let map = |name: &str| -> Result<(u64, u64)> {
        let (Some(handle), Some(base), Some(size)) =
            (d.handle(name), d.value_u64(&alloc::format!("{name}-base")), d.value_u64(&alloc::format!("{name}-size")))
        else {
            fail!("no {name} window")
        };
        let memory = sys::mem_physical(handle, base, size).map_err(|e| alloc::format!("{name}: {e:?}"))?;
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map_err(|e| alloc::format!("{name}: {e:?}"))?;
        Ok((at, size))
    };
    let (asc, _) = map("asc")?;
    let (mailbox, _) = map("mailbox")?;
    let (nub, nub_size) = map("nub")?;
    let (admac, _) = map("admac")?;
    let verbose = boot.value_u64("verbose") == Some(1);
    let mut supervisor = Service::from(boot);
    let running = r(asc, 0x44) & 0x10 != 0;
    let (mut aop, ledger, mut handed) = match (supervisor.handoff(), running) {
        (Some(handoff), true) => {
            let Some((aop, ledger, server)) = take_over(&handoff, mailbox, admac, verbose) else { fail!("the last run's handoff could not be read") };
            println!("aop: took over the running AOP and {} buffers (start {})", ledger.borrow().len(), supervisor.start());
            (aop, ledger, Some(server))
        }
        // Its last owner ended without handing it over. It cannot be started again once halted, and its
        // buffers went with that owner, so the microphones stay off until the machine restarts.
        (None, true) => fail!("the AOP is running without a handoff from its last owner; the microphones need a restart of the machine"),
        (Some(_), false) => fail!("a handoff for an AOP that is not running"),
        (None, false) => {
            let (Some(authority), Some(device)) = (d.handle("dma"), d.value_u64("dma")) else { fail!("no DMA grant") };
            let space = DmaSpace::platform(authority, device, 16384).map_err(|e| alloc::format!("AOP DART: {e:?}"))?;
            patch_bootargs(nub, nub_size, verbose)?;
            let ledger: Ledger = Rc::new(RefCell::new(Vec::new()));
            let mut rt = Rtkit::with_allocator(mailbox, Some(Box::new(Tracked { space, ledger: ledger.clone() })), (0, 0));
            rt.syslog = verbose;
            let mut aop = Aop {
                rt,
                endpoints: (0..afk::ENDPOINTS).map(|_| Endpoint { buffer: None, rx: None, tx: None, started: false }).collect(),
                audio: None,
                services: Vec::new(),
                seq: 0,
                reply: None,
                cookie: 0,
                admac,
                ring: None,
                period: alloc::vec![0; PERIOD_BYTES as usize],
                done: 0,
                streaming: false,
                verbose,
            };
            let start = sys::clock();
            aop.boot(asc)?;
            println!("aop: running, {} services, audio ready after {} ms", aop.services.len(), (sys::clock() - start) / 1_000_000);
            aop.configure()?;
            println!("aop: microphones configured, off");
            (aop, ledger, None)
        }
    };
    // The check runs once a boot, not again after each restart.
    if boot.value("mode") == Some("check") && handed.is_none() {
        let ms = boot.value_u64("ms").unwrap_or(2000).min(5000);
        let mut meter = level::Meter::new();
        let start = sys::clock();
        let result = aop.capture(ms, &mut meter);
        report(&meter, (sys::clock() - start) / 1_000_000);
        result?;
        println!("mic: capture check passed; microphones off");
    }
    // The last run's services, with every program's endpoint still open; else a new registration.
    let mut service = match (handed.take().flatten(), boot.handle("services")) {
        (Some((mut service, stopped)), _) => {
            // The microphones were off from the last run's stop until this run turns them on again: a capturing
            // session reads that as dropped frames. The 150 ms is the microphones' own turn-on and settle time.
            let off = (sys::clock().saturating_sub(stopped) / 1_000_000 + 150) * audio::RATE as u64 / 1000;
            service.captures.gap(off);
            println!("mic: capture service carried over, {} sessions capturing (start {})", service.captures.capturing(), supervisor.start());
            Some(service)
        }
        (None, Some(admin)) => {
            let service = Server::register(admin, audio::CHANNELS, supervisor.start() > 1).map_err(|e| alloc::format!("register: {e:?}"))?;
            println!("mic: capture service registered (start {})", supervisor.start());
            Some(service)
        }
        (None, None) => None,
    };
    match &mut service {
        Some(service) => serve(&mut aop, service, &supervisor),
        None => {
            while !supervisor.stop_requested() {
                aop.work()?;
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(20));
            }
        }
    }
    // Init asked this run to stop.
    hand_over(&mut aop, &ledger, service.as_ref(), &supervisor)?;
    // The handles went with the handoff: nothing here closes them.
    core::mem::forget(service);
    Ok(())
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("AOP bootstrap");
    match run(&boot) {
        // A clean stop: exit, and init starts the next run with the same grants and this run's handoff.
        Ok(()) => return 0,
        Err(error) => println!("aop: stopped: {error}"),
    }
    // A failure keeps the grants and the buffers with this process: the AOP may still be using them.
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
    }
}
