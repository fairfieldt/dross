// SPDX-License-Identifier: GPL-2.0-only
//! Protected speaker lease under the Asahi J413 thermal model. With AP88 low,
//! start NCO1/MCA1 playback (ADMAC 4) and the MCA2 sense FE. In the kernel's
//! AP88 window, set up the four amplifiers in mute with V/I sense, start sense
//! capture (ADMAC 11) and hand each contiguous 4096-frame block, frozen
//! read-only, to the model process. The lease is renewed only when every
//! volume in effect is within the model's per-speaker limit, sense is live,
//! gains read back as commanded and no documented fault latch is set. Once the
//! model admits the test volume, the amplifiers play a low-level tone.
//! Spans recycle through the custody ring for LEASE_NS; then renewal stops and
//! the kernel cuts AP88. Sense samples go only to the model; only derived
//! values are logged.
use super::*;
use crate::{
    codec,
    speaker::{self as sp, admac as ad, sense},
};
use dross_abi::audio_cutoff as op;

/// Unmuted test level: DVC -20 dB with a -20 dBFS tone, about -40 dB below
/// full scale at the 18.5 dBV amplifier level (tens of mV, a few mW).
const UNMUTE_DVC: u8 = 0x28;
const TONE_AMPLITUDE: f64 = 0.1;
/// Continuous model-gated lease length, then a planned stop and kernel cut.
const LEASE_NS: u64 = 120_000_000_000;
/// Bounds on how far captures may lag their nominal stamps before the NCO
/// switches rate (window minimum over LOG_EVERY periods, about 4 s).
const LATE_HIGH_NS: u64 = 4_000_000;
const LATE_LOW_NS: u64 = 1_000_000;
/// Runs after which a timing failure no longer restarts the owner by itself.
const RECOVERIES: u64 = 20;
/// The tone plays for this many periods (about 2 s), then silence while the
/// amplifiers stay active and the model keeps deciding.
const TONE_PERIODS: u64 = 24;
/// Log every period at first, then one summary line per this many periods.
const LOG_EVERY: u64 = 50;
/// A serving owner (the desktop) logs its routine lines about once a minute, so
/// the shared kernel log keeps other programs' lines; changes and failures always.
const QUIET_EVERY: u64 = 700;
/// RX fill: distinguishes "DMA never wrote" from "the line carried zeros".
const FILL: i16 = 0x7f7f;
/// Clean and invalidate the CPU cache over a DMA range (EL0 DC CIVAC, UCI set).
fn civac(ptr: u64, len: u64) {
    let mut at = ptr & !63;
    while at < ptr + len {
        unsafe { core::arch::asm!("dc civac, {0}", in(reg) at, options(nostack, preserves_flags)) };
        at += 64;
    }
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) };
}
/// Active-mode sense must be live: every I/V channel neither untouched fill,
/// nor saturated, nor flat zero across the whole capture.
fn live(stats: &sense::Stats) -> bool {
    (0..sense::CHANNELS).all(|c| stats.peak[c] < 32000 && stats.mean[c] != FILL as i32 && stats.peak[c] != 0)
}
/// ADMAC channel 11 as the feedback custody ledger's descriptor/report FIFO.
struct SenseFifo {
    ch: u64,
    desc: u64,
    report: u64,
}
impl crate::periods::Fifo for SenseFifo {
    fn descriptor_ring(&mut self) -> Result<u32, ()> {
        Ok(r(self.ch, ad::DESC_RING))
    }
    fn write_descriptor_word(&mut self, value: u32) -> Result<(), ()> {
        w(self.desc, 0, value);
        Ok(())
    }
    fn report_ring(&mut self) -> Result<u32, ()> {
        Ok(r(self.ch, ad::REPORT_RING))
    }
    fn read_report_word(&mut self) -> Result<u32, ()> {
        Ok(r(self.report, 0))
    }
}

fn w(base: u64, off: u64, v: u32) {
    io::write32(base + off, v);
    io::device_fence();
}
fn r(base: u64, off: u64) -> u32 {
    io::device_fence();
    io::read32(base + off)
}
fn m(base: u64, off: u64, mask: u32, v: u32) {
    let old = r(base, off);
    w(base, off, (old & !mask) | (v & mask));
}
/// The transport back to the state firmware leaves at boot: the sense and speaker
/// units off and both channels stopped with their rings dropped (Linux terminate_all),
/// the sync generators and MCLKs off (mca_fe_disable_clocks), the BE ports disabled,
/// then the NCO channel off. A stop ends with it; a run without a handoff starts with it.
fn to_boot_state(admac: u64, mca: u64, nco: u64) {
    let (fe, sfe) = (mca + sp::cluster(sp::FE), mca + sp::cluster(sense::FE));
    m(sfe + sense::RXB, sp::SERDES_STATUS, sp::SERDES_EN, 0);
    w(admac, ad::RX_STOP, ad::start_bit(sense::CHANNEL));
    m(fe + sp::TXA, sp::SERDES_STATUS, sp::SERDES_EN, 0);
    w(admac, ad::TX_STOP, ad::start_bit(sp::CHANNEL));
    for ch in [sp::CHANNEL, sense::CHANNEL] {
        w(admac + ad::chan(ch), ad::CTL, ad::CTL_RST_RINGS);
        w(admac + ad::chan(ch), ad::CTL, 0);
    }
    m(sfe, sp::SYNCGEN_STATUS, 1, 0);
    m(fe, sp::SYNCGEN_STATUS, 1, 0);
    m(fe, sp::STATUS, 1, 0);
    for be in sp::BE {
        m(mca + sp::cluster(be), sp::PORT_ENABLES, sp::PORT_ENABLE_BITS, 0);
    }
    m(nco + sp::NCO_STRIDE * sp::FE as u64, 0, 1 << 31, 0);
}

/// A codec's settling delay inside the muted-init window, before the first renewal: spun, as the I2C polls
/// are there, since a 2 ms sleep per amplifier woke about 3 ms late on a loaded boot and the four overran the
/// window (results/apple-m2/session/run-301-efd35d62). Slept once the lease runs. Returns the time it took.
fn window_delay(ms: u64) -> u64 {
    let start = sys::clock();
    if SLEEP_POLLS.load(core::sync::atomic::Ordering::Relaxed) {
        sleep(ms);
    } else {
        spin(ms * 1_000_000);
    }
    sys::clock() - start
}

fn spin(ns: u64) {
    let until = sys::clock() + ns;
    while sys::clock() < until {
        core::hint::spin_loop();
    }
}
const AMPS: [(usize, u8); 4] = [(0, 0x38), (0, 0x39), (1, 0x3b), (1, 0x3c)];
use sp::admits;

struct Ring {
    ch: u64,
    desc: u64,
    report: u64,
    iova: u64,
    bytes: u64,
    submitted: u64,
}
impl Ring {
    fn new(admac: u64, channel: u32, iova: u64, bytes: u64) -> Self {
        Self {
            ch: admac + ad::chan(channel),
            desc: admac + ad::desc_write(channel),
            report: admac + ad::report_read(channel),
            iova,
            bytes,
            submitted: 0,
        }
    }
    fn submit(&mut self, periods: u64) {
        for _ in 0..periods {
            let at = self.iova + (self.submitted % 4) * self.bytes;
            w(self.desc, 0, at as u32);
            w(self.desc, 0, (at >> 32) as u32);
            w(self.desc, 0, self.bytes as u32);
            w(self.desc, 0, ad::NOTIFY);
            self.submitted += 1;
        }
    }
    /// One report, if the ring holds one: Err on ring error.
    fn take(&self) -> Result<Option<[u32; 4]>, u32> {
        let ring = r(self.ch, ad::REPORT_RING);
        let status = r(self.ch, ad::INTSTATUS1);
        if ring & (1 << 10) != 0 || status & ad::ERR != 0 {
            return Err(ring | status << 16);
        }
        if ring & (1 << 8) != 0 {
            return Ok(None);
        }
        let words = [r(self.report, 0), r(self.report, 0), r(self.report, 0), r(self.report, 0)];
        w(self.ch, ad::INTSTATUS1, ad::DESC_DONE);
        Ok(Some(words))
    }
    fn configure(&self, carveout: u32, bus_width: u32, fifoctl: u32) {
        w(self.ch, ad::CARVEOUT, carveout);
        m(self.ch, ad::BUS_WIDTH, 0xff, bus_width);
        w(self.ch, ad::FIFOCTL, fifoctl);
        w(self.ch, ad::CTL, 1);
        w(self.ch, ad::CTL, 0);
        w(self.ch, ad::INTSTATUS1, ad::DESC_DONE | ad::ERR);
    }
}

/// The most programs' connections to `audio` served at once; more are refused until one closes.
const MAX_FACTORIES: usize = 32;

/// Application endpoints from the boot graph and from programs' connections to the
/// `audio` broker service, mixed into the speaker ring.
/// Stream data is copied out of each received Memory and the handle closed
/// before the reply; clients never see the DMA ring.
pub struct Service {
    endpoints: alloc::vec::Vec<(dross_rt::owned::Channel, audiod::stream::Endpoint, u64)>,
    pub mixer: audiod::stream::Mixer,
    pub writes: u64,
    next_key: u64,
    /// The broker admin connection `audio` is registered on, until `register` takes it.
    admin: Option<Handle>,
    registration: Option<audiod::factory::Registration>,
}
impl Service {
    pub fn new(handles: alloc::vec::Vec<(Handle, audiod::stream::Endpoint)>, admin: Option<Handle>) -> Self {
        let mut mixer = audiod::stream::Mixer::new();
        let endpoints = handles
            .into_iter()
            .enumerate()
            .map(|(key, (h, kind))| {
                if kind == audiod::stream::Endpoint::Stream {
                    let _ = mixer.open(key as u64);
                }
                // SAFETY: init moved each endpoint to this process alone.
                (unsafe { dross_rt::owned::Channel::from_raw(h) }, kind, key as u64)
            })
            .collect();
        let next_key = 1 << 32;
        Self { endpoints, mixer, writes: 0, next_key, admin, registration: None }
    }
    pub fn active(&self) -> bool {
        !self.endpoints.is_empty() || self.admin.is_some() || self.registration.is_some()
    }
    /// Registers `audio` on the broker, once, when the speakers are about to serve: programs connect only to a
    /// run that can play. Waits for the broker, so never inside the timed loop. `resumed`: a later run of this
    /// driver, on the same admin connection.
    pub fn register(&mut self, resumed: bool) {
        let Some(admin) = self.admin.take() else { return };
        match audiod::factory::Registration::register(admin, resumed) {
            Ok(registration) => {
                dross_rt::println!("audio-service: registered `audio`");
                self.registration = Some(registration);
            }
            Err(e) => dross_rt::println!("audio-service: `audio` not registered: {e:?}"),
        }
    }
    /// The streams applications opened through the factory, for the next run of
    /// this driver: their clients keep the same channel across a restart.
    /// Queued audio is dropped. Init-wired endpoints are init's to give again.
    fn take_opened(&mut self) -> alloc::vec::Vec<Handle> {
        let mut taken = alloc::vec::Vec::new();
        let mut i = 0;
        while i < self.endpoints.len() {
            // Streams only: programs' factory connections end with this run, and they connect again.
            if self.endpoints[i].2 >= 1 << 32 && self.endpoints[i].1 == audiod::stream::Endpoint::Stream {
                let (channel, _, key) = self.endpoints.remove(i);
                self.mixer.close(key);
                taken.push(channel.into_raw());
            } else {
                i += 1;
            }
        }
        taken
    }
    /// Streams and the system volume a previous run handed over.
    fn adopt(&mut self, volume: audiod::stream::Volume, streams: &[Handle]) {
        self.mixer.volume = volume;
        for &h in streams {
            let key = self.next_key;
            if self.mixer.open(key).is_ok() {
                self.next_key += 1;
                // SAFETY: the previous run moved this stream's server end to this process.
                self.endpoints.push((unsafe { dross_rt::owned::Channel::from_raw(h) }, audiod::stream::Endpoint::Stream, key));
            } else {
                let _ = sys::close(h);
            }
        }
    }
    /// Answer every waiting request without blocking.
    pub fn poll(&mut self) {
        use audiod::stream::{self as st, Endpoint, Request};
        // Programs' new connections to `audio`, each a factory of its own (the broker waits 2 s for this).
        if let Some(registration) = &self.registration {
            let factories = self.endpoints.iter().filter(|e| e.1 == Endpoint::Factory && e.2 >= 1 << 32).count();
            for endpoint in registration.accept(MAX_FACTORIES.saturating_sub(factories)) {
                // SAFETY: the broker moved this connection's end to this process alone.
                let channel = unsafe { dross_rt::owned::Channel::from_raw(endpoint.into_raw()) };
                self.endpoints.push((channel, Endpoint::Factory, self.next_key));
                self.next_key += 1;
            }
        }
        let mut closed = alloc::vec::Vec::new();
        let mut opened = alloc::vec::Vec::new();
        for (i, (channel, kind, key)) in self.endpoints.iter().enumerate() {
            loop {
                let now = sys::clock();
                let mut message = match channel.receive(dross_rt::deadline::Deadline::at_monotonic_ns(now)) {
                    Ok(m) => m,
                    Err(Error::PeerClosed) => {
                        closed.push(i);
                        break;
                    }
                    Err(_) => break,
                };
                let request = Request::check(message.bytes(), message.handle_count(), *kind, now);
                let mut handed = None;
                let (status, id) = match request {
                    Err(e) => (e as i32, 0),
                    Ok(r) => {
                        let status = match r.op {
                            st::STREAM_WRITE => {
                                let bytes = r.value as u64 * audiod::FRAME_BYTES as u64;
                                let memory = message.take_handle(0).map(|h| h.into_raw());
                                let result = memory.ok_or(Error::InvalidArgs).and_then(|h| {
                                    let copied = copy_in(h, bytes).and_then(|pcm| self.mixer.write(*key, &pcm));
                                    let _ = sys::close(h);
                                    copied
                                });
                                self.writes += result.is_ok() as u64;
                                result.err().map_or(0, |e| e as i32)
                            }
                            st::VOLUME_SET => {
                                self.mixer.volume = st::Volume { level: r.value as u8, muted: r.flag == 1 };
                                dross_rt::println!("audio-service: volume {} muted={}", r.value, r.flag == 1);
                                0
                            }
                            st::CLOSE => {
                                closed.push(i);
                                0
                            }
                            st::STREAM_OPEN => {
                                let key = self.next_key;
                                match self.mixer.open(key).and_then(|()| dross_rt::owned::Channel::pair()) {
                                    Ok((server, client)) => {
                                        self.next_key += 1;
                                        opened.push((server, Endpoint::Stream, key));
                                        handed = Some(client);
                                        0
                                    }
                                    Err(e) => {
                                        self.mixer.close(key);
                                        e as i32
                                    }
                                }
                            }
                            _ => 0,
                        };
                        (status, r.id)
                    }
                };
                let queued = if *kind == Endpoint::Stream { self.mixer.queued(*key).unwrap_or(0) as u32 } else { 0 };
                let reply = st::reply(id, status, queued, self.mixer.volume);
                if let Ok(mut m) = dross_rt::owned::Message::try_from_bytes(&reply) {
                    if let Some(client) = handed {
                        let _ = m.try_push_handle(client.into_untyped());
                    }
                    let _ = channel.try_send(m);
                }
            }
        }
        self.endpoints.extend(opened);
        for i in closed.into_iter().rev() {
            let (_, _, key) = self.endpoints.remove(i);
            self.mixer.close(key);
        }
    }
}
/// Copy one client Memory read-only, with volatile reads, then unmap it.
fn copy_in(memory: Handle, bytes: u64) -> Result<alloc::vec::Vec<u8>, Error> {
    let map_bytes = bytes.div_ceil(4096) * 4096;
    let at = sys::vm_map(memory, 0, map_bytes, 0, vm::READ)?;
    let mut out = alloc::vec::Vec::new();
    out.try_reserve_exact(bytes as usize).map_err(|_| Error::NoMemory)?;
    for i in 0..bytes {
        out.push(unsafe { core::ptr::read_volatile((at + i) as *const u8) });
    }
    let _ = sys::vm_unmap(at, map_bytes);
    Ok(out)
}
/// Recycle every finished TX span. With `mix`, each span is refilled from the
/// mixer just before its descriptor goes back on the ring.
fn feed(out: &mut Ring, mut mix: Option<&mut Service>, tx_ptr: u64) -> bool {
    loop {
        match out.take() {
            Ok(Some(_)) => {
                if let Some(svc) = mix.as_deref_mut() {
                    let span = tx_ptr + (out.submitted % 4) * sp::PERIOD_BYTES;
                    let frames = unsafe {
                        core::slice::from_raw_parts_mut(span as *mut [i32; 4], (sp::PERIOD_BYTES / 16) as usize)
                    };
                    svc.mixer.mix(frames);
                    civac(span, sp::PERIOD_BYTES);
                }
                out.submit(1);
            }
            Ok(None) => return true,
            Err(e) => {
                dross_rt::println!("audio-lease: TX ring error {e:#x}");
                return false;
            }
        }
    }
}

impl Owner {
    pub fn speaker_lease(
        &mut self,
        cutoff_descriptor: Handle,
        playback_descriptor: Handle,
        model: Handle,
        mut service: Service,
        supervisor: &mut dross_rt::service::Service,
    ) -> bool {
        use crate::feedback::{self as fb, client::Client};
        // SAFETY: init moved this channel end to this process alone.
        let model = unsafe { dross_rt::owned::Channel::from_raw(model) };
        let say = |s: &str| {
            dross_rt::println!("audio-lease: {s}");
            false
        };
        // Authorities.
        let Ok(cd) = Bootstrap::read(cutoff_descriptor) else { return say("cutoff descriptor unreadable") };
        let Some(cutoff) = cd.handle("cutoff") else { return say("no cutoff") };
        if cd.value("profile") != Some("j413-ap88-muted-init-v1")
            || !info(cutoff).is_ok_and(|i| i[5] == op::NATIVE_MUTED_INIT_SCOPE)
        {
            return say("cutoff profile refused");
        }
        let Ok(pd) = Bootstrap::read(playback_descriptor) else { return say("playback descriptor unreadable") };
        if pd.value("profile") != Some("j413-speaker-playback-v1") {
            return say("playback profile refused");
        }
        let map = |name: &str| -> Result<u64, Error> {
            let base = pd.value_u64(&format!("{name}-base")).ok_or(Error::InvalidArgs)?;
            let size = pd.value_u64(&format!("{name}-size")).ok_or(Error::InvalidArgs)?;
            let memory = sys::mem_physical(pd.handle(name).ok_or(Error::AccessDenied)?, base, size)?;
            sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE)
        };
        let (Ok(admac), Ok(mca), Ok(switch), Ok(nco)) = (map("admac"), map("mca"), map("switch"), map("nco")) else {
            return say("window map failed");
        };
        let (Some(dma), Some(group)) = (pd.handle("dma"), pd.value_u64("dma")) else { return say("no DMA group") };
        let epoch = match sys::audio_cutoff_claim(cutoff) {
            Ok(e) => e,
            Err(e) => return say(&alloc::format!("CLAIM {e:?}")),
        };
        let shutdown_pin = self.pinctrl_view + 4 * pins::SHUTDOWN_PIN as u64;
        if r(shutdown_pin, 0) & 1 != 0 {
            return say("AP88 not low");
        }
        let tx_bytes = (sp::PERIOD_BYTES * sp::PERIODS as u64) as usize;
        let rx_bytes = (sense::PERIOD_BYTES * sense::PERIODS as u64) as usize;
        // DMA before ADMAC power: translation is installed while sio_adma is off. A
        // previous run's stop hands over its SIO DART domain and both buffers, which
        // stay mapped; otherwise this run creates them.
        let adopted = supervisor.handoff().and_then(|h| handover::adopt(&h, tx_bytes, rx_bytes));
        let handed_over = adopted.is_some();
        let (space, tx, rx) = match adopted {
            Some((space, tx, rx, volume, streams)) => {
                service.adopt(volume, &streams);
                dross_rt::println!(
                    "audio-lease: adopted the previous run's DMA domain and buffers, {} streams, volume {volume:?}",
                    streams.len()
                );
                (space, tx, rx)
            }
            None => {
                let mut space = match dross_rt::pci::DmaSpace::platform(dma, group, 16384) {
                    Ok(s) => s,
                    Err(e) => return say(&alloc::format!("DART {e:?}")),
                };
                let (Ok(tx), Ok(rx)) = (
                    space.alloc_with(tx_bytes, dross_abi::dma::READ),
                    space.alloc_with(rx_bytes, dross_abi::dma::WRITE),
                ) else {
                    return say("DMA buffers failed");
                };
                (space, tx, rx)
            }
        };
        unsafe {
            core::ptr::write_bytes(tx.ptr as *mut u8, 0, tx_bytes);
            core::slice::from_raw_parts_mut(rx.ptr as *mut i16, rx_bytes / 2).fill(FILL);
        }
        civac(tx.ptr, tx_bytes as u64);
        civac(rx.ptr, rx_bytes as u64);
        let run = supervisor.start();
        let step = |what: &str| dross_rt::println!("audio-lease: run {run}: {what}");
        // Power, clocks and controllers while AP88 is low.
        step("powering the audio domains");
        if let Err(e) = self.power.ensure_on(apple_pmgr::Domain::AudioDma, sys::after_ms(500)) {
            return say(&alloc::format!("AudioDma {e:?}"));
        }
        for d in [apple_pmgr::Domain::Mca0, apple_pmgr::Domain::Mca1, apple_pmgr::Domain::Mca2, apple_pmgr::Domain::I2c1, apple_pmgr::Domain::I2c3] {
            if let Err(e) = self.power.ensure_on(d, sys::after_ms(500)) {
                return say(&alloc::format!("{d:?} {e:?}"));
            }
        }
        // Read every domain back before a register access: a load from an unpowered
        // block stalls the CPU (and this owner is on CPU 0) instead of faulting.
        let mut states = [0u32; 6];
        for (i, d) in [
            apple_pmgr::Domain::AudioDma,
            apple_pmgr::Domain::Mca0,
            apple_pmgr::Domain::Mca1,
            apple_pmgr::Domain::Mca2,
            apple_pmgr::Domain::I2c1,
            apple_pmgr::Domain::I2c3,
        ]
        .into_iter()
        .enumerate()
        {
            match self.power.read_state(d, sys::after_ms(500)) {
                Ok(o) if !o.uncertain && (o.raw >> 4) & 15 == 15 => states[i] = o.raw,
                other => return say(&alloc::format!("{d:?} not on ({other:?}); no register access")),
            }
        }
        step(&alloc::format!("domains on {states:x?}; NCO, MCA and ADMAC next"));
        if !handed_over {
            // A crashed run leaves the transport running; the kernel stopped ADMAC
            // before giving this run the stream. Start from the boot state as after a stop.
            to_boot_state(admac, mca, nco);
        }
        let n = nco + sp::NCO_STRIDE * sp::FE as u64;
        let (Ok(nominal), Ok(slow)) =
            (crate::nco::Image::for_j413_rate(sp::BCLK_HZ), crate::nco::Image::for_j413_rate(sp::NCO_HZ))
        else {
            return say("NCO rate");
        };
        // Start at the nominal rate; the loop below keeps the captures' lag behind
        // their nominal stamps between LATE_LOW_NS and LATE_HIGH_NS.
        step("NCO rate words");
        for (i, v) in nominal.words().into_iter().enumerate() {
            w(n, 4 + 4 * i as u64, v);
        }
        step("NCO enable");
        let mut nco_slow = false;
        m(n, 0, 1 << 31, 1 << 31);
        step("I2C inspect");
        for c in &mut self.controllers {
            if let Err(e) = c.inspect() {
                return say(&alloc::format!("I2C inspect {e:?}"));
            }
        }
        // MCA: BE ports, speaker FE1 (TX, clock provider), sense FE2 (RXB, consumer).
        step("MCA BE ports");
        for be in sp::BE {
            let c = mca + sp::cluster(be);
            w(c, sp::PORT_DATA_SEL, sp::PORT_DATA);
            w(c, sp::PORT_CLOCK_SEL, sp::PORT_CLOCK);
            m(c, sp::PORT_ENABLES, sp::PORT_ENABLE_BITS, sp::PORT_ENABLE_BITS);
        }
        let fe = mca + sp::cluster(sp::FE);
        let tx_unit = fe + sp::TXA;
        step("MCA speaker FE");
        w(tx_unit, sp::TX_BITSTART, 1);
        let (mask, conf) = sp::tx_serdes_conf();
        m(tx_unit, sp::TX_SERDES_CONF, mask, conf);
        for (i, v) in sp::tx_slot_masks().into_iter().enumerate() {
            w(tx_unit, sp::TX_SERDES_SLOTMASK + 4 * i as u64, v);
        }
        step("MCA switch");
        w(switch, sp::DMA_ADAPTER.0, sp::DMA_ADAPTER.1);
        step("MCA speaker FE clock");
        for (off, v) in &sp::FE_CLOCK[1..] {
            w(fe, *off, *v);
        }
        w(fe, sp::FE_CLOCK[0].0, sp::FE_CLOCK[0].1);
        m(fe, sp::SYNCGEN_STATUS, 1, 1);
        m(fe, sp::STATUS, 1, 1);
        let sfe = mca + sp::cluster(sense::FE);
        let rx_unit = sfe + sense::RXB;
        step("MCA sense FE");
        w(rx_unit, sense::RX_BITSTART, 1);
        let (mask, conf) = sense::rx_serdes_conf();
        m(rx_unit, sense::RX_SERDES_CONF, mask, conf);
        w(rx_unit, sense::RX_SLOTMASK, sense::RX_SLOT_MASKS[0]);
        w(rx_unit, sense::RX_SLOTMASK + 4, sense::RX_SLOT_MASKS[1]);
        w(rx_unit, sense::RX_SERDES_PORT, sense::PORTMASK);
        w(switch, sense::DMA_ADAPTER.0, sense::DMA_ADAPTER.1);
        w(sfe, sp::SYNCGEN_MCLK_SEL, sense::MCLK_SEL);
        m(sfe, sp::SYNCGEN_STATUS, 1, 1);
        step("MCA set; ADMAC next");
        // ADMAC: zeros out on 4, sense in on 11.
        w(admac, ad::TX_STOP, ad::start_bit(sp::CHANNEL));
        w(admac, ad::RX_STOP, ad::start_bit(sense::CHANNEL));
        let mut out = Ring::new(admac, sp::CHANNEL, tx.iova, sp::PERIOD_BYTES);
        let inp = Ring::new(admac, sense::CHANNEL, rx.iova, sense::PERIOD_BYTES);
        out.configure(ad::CARVEOUT_VALUE, ad::BUS_WIDTH_VALUE, ad::FIFOCTL_VALUE);
        inp.configure(ad::CARVEOUT_VALUE, sense::BUS_WIDTH_VALUE, sense::FIFOCTL_VALUE);
        out.submit(4);
        let early = |unit: u64, conf_reg: u64, sync: u32| {
            m(unit, conf_reg, sp::SYNC_SEL_MASK, 0);
            m(unit, conf_reg, sp::SYNC_SEL_MASK, 7 << 16);
            m(unit, sp::SERDES_STATUS, sp::SERDES_EN | sp::SERDES_RST, sp::SERDES_RST);
            spin(50_000);
            m(unit, conf_reg, sp::SYNC_SEL_MASK, 0);
            m(unit, conf_reg, sp::SYNC_SEL_MASK, sync << 16);
            spin(100_000);
        };
        early(tx_unit, sp::TX_SERDES_CONF, sp::FE + 1);
        w(admac, ad::TX_START, ad::start_bit(sp::CHANNEL));
        m(tx_unit, sp::SERDES_STATUS, sp::SERDES_EN | sp::SERDES_RST, sp::SERDES_EN);
        spin(30_000_000);
        let mut tx_reports = 0u64;
        // Bounded: four periods were submitted; stale reports would otherwise spin here.
        while tx_reports < 8 {
            match out.take() {
                Ok(Some(_)) => {
                    tx_reports += 1;
                    out.submit(1);
                }
                _ => break,
            }
        }
        dross_rt::println!(
            "audio-lease: clocks and zeros running with AP88 low: tx_reports={tx_reports} conf={:#x}/{:#x}",
            r(tx_unit, sp::TX_SERDES_CONF),
            r(rx_unit, sense::RX_SERDES_CONF)
        );
        // Programs connect from here on: registering waits for the broker, so before the window opens.
        service.register(supervisor.start() > 1);
        let serving = service.active();
        let mut mixing = false;
        // The kernel window.
        let deadline = match sys::audio_cutoff_begin(cutoff, epoch) {
            Ok(d) => d,
            Err(e) => return say(&alloc::format!("BEGIN {e:?}")),
        };
        let high = sys::clock();
        dross_rt::println!("audio-lease: window deadline=+{}ns", deadline - high);
        sleep(2);
        dross_rt::println!("audio-lease: window sleep(2) took {}ns", sys::clock() - high);
        let pins = match self.pin_snapshot() {
            Ok(p) => p,
            Err(()) => return say("pins unavailable in window"),
        };
        let mut ready = true;
        for bus in 0..2 {
            let bus_id = self.controllers[bus].bus();
            match pins.validate(bus_id).map_err(|_| ()).and_then(|p| self.controllers[bus].initialize(p).map_err(|_| ())) {
                Ok(_) => {}
                Err(()) => ready = false,
            }
        }
        // The headphone codec comes up later, once the lease is protected: the
        // window's 246 ms has no room for it before the first renewal.
        let mut jack = false;
        let mut tip = None;
        let mut plug_raw = None;
        for &(bus, address) in &AMPS {
            if !ready {
                break;
            }
            let mut waited = 0u64;
            let mut delay = |ms: u64| waited += window_delay(ms);
            let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) = (&mut self.controllers[bus], &mut delay);
            let id = crate::probe::codec(a.0, address).map(|c| c.revision_and_pg);
            let init = codec::muted_init(&mut a, address).map(|r| r.power_control);
            let tdm = codec::tdm_config(&mut a, address);
            let muted = codec::mute(&mut a, address);
            dross_rt::println!(
                "audio-lease: +{}ns amp {address:#04x} id={id:x?} init={init:x?} tdm={tdm:x?} mute={muted:x?} delays={waited}ns",
                sys::clock() - high
            );
            ready &= id.is_ok() && init.is_ok() && tdm.is_ok() && muted.is_ok();
            ready &= feed(&mut out, None, tx.ptr);
        }
        if !ready {
            say("amplifier setup failed; no renewal, kernel cut follows");
        }
        // Sense capture. The sample-clock origin is taken just before the
        // descriptors and RX_START, so every modeled boundary precedes the
        // hardware one it stands for.
        let config = match audiod::protection::OwnerConfig::j413_48k([codec::AMP_GAIN_MB; 4], [-10_000; 4]) {
            Ok(c) => c,
            Err(_) => return say("owner config refused"),
        };
        early(rx_unit, sense::RX_SERDES_CONF, sense::FE + 1);
        let anchor = sys::clock();
        let session = fb::ModeledEpoch::new(epoch, anchor, config);
        let layout = crate::periods::Layout::new(rx.iova, crate::periods::BACKING_BYTES);
        let (Ok(session), Ok(layout)) = (session, layout) else { return say("feedback epoch refused") };
        let Ok(mut client) = Client::modeled(session, layout) else { return say("feedback client refused") };
        let mut fifo = SenseFifo {
            ch: admac + ad::chan(sense::CHANNEL),
            desc: admac + ad::desc_write(sense::CHANNEL),
            report: admac + ad::report_read(sense::CHANNEL),
        };
        for _ in 0..crate::periods::PERIODS {
            if client.publish_one(&mut fifo, sys::clock()).is_err() {
                ready = false;
            }
        }
        let setup = dross_rt::owned::Message::try_from_bytes(&fb::encode_setup(epoch, anchor, config));
        if setup.ok().and_then(|m| model.try_send(m).ok()).is_none() {
            say("model setup not delivered; no renewal");
            ready = false;
        }
        w(admac, ad::RX_START, ad::start_bit(sense::CHANNEL));
        m(rx_unit, sp::SERDES_STATUS, sp::SERDES_EN | sp::SERDES_RST, sp::SERDES_EN);
        dross_rt::println!("audio-lease: sense started +{}ns", anchor - high);
        // During the first (muted) capture: characterise the latches, then
        // apply the J413 speaker settings with the volume at mute.
        for &(bus, address) in &AMPS {
            if !ready {
                break;
            }
            let mut delay = |ms: u64| {
                window_delay(ms);
            };
            let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) = (&mut self.controllers[bus], &mut delay);
            let before = codec::latches(&mut a, address);
            let cleared = codec::clear_latches(&mut a, address).and_then(|()| codec::latches(&mut a, address));
            let settings = codec::speaker_settings(&mut a, address);
            let volume = codec::set_volume(&mut a, address, codec::DVC_MUTE);
            dross_rt::println!(
                "audio-lease: +{}ns amp {address:#04x} latches since reset={:x?} after clear={:x?} settings={settings:x?} volume={volume:?}",
                sys::clock() - high,
                before.map(|l| l.raw),
                cleared.map(|l| l.raw)
            );
            ready &= before.is_ok_and(|l| !l.faulted()) && cleared.is_ok() && settings.is_ok() && volume.is_ok();
            ready &= feed(&mut out, None, tx.ptr);
        }
        if !ready {
            say("speaker settings failed; no renewal, kernel cut follows");
        }
        let mut k = 0u64;
        let mut last_deadline = deadline;
        let mut renewing = ready;
        let mut dvc = codec::DVC_MUTE;
        let mut max_early = 0u64;
        // The smallest lateness of a capture's detection behind its nominal end, per log window.
        let mut min_late = u64::MAX;
        let mut unmuted = false;
        // Muted because the model limits the speakers (logged once per hold).
        let mut held = false;
        let watch_until = |d: u64| d + 60_000_000;
        let mut stopping = false;
        // A failure of timing rather than of the speakers (a late decision, a refused
        // renewal, a fast clock): after the cut this run ends, and init's next run
        // takes a fresh lease. Faults, dead sense or a model limit keep them off.
        let mut transient = false;
        loop {
            if supervisor.stop_requested() {
                // Init restarts or replaces this driver: silence first, then the cut.
                say("stop requested: muting the amplifiers and cutting AP88");
                for &(bus, address) in &AMPS {
                    let mut delay = |ms: u64| sleep(ms);
                    let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                        (&mut self.controllers[bus], &mut delay);
                    let _ = codec::set_volume(&mut a, address, codec::DVC_MUTE);
                }
                if let Err(e) = sys::audio_cutoff_revoke(cutoff, epoch) {
                    dross_rt::println!("audio-lease: REVOKE {e:?}; the deadline cuts AP88");
                }
                stopping = true;
                break;
            }
            let now = sys::clock();
            if r(shutdown_pin, 0) & 1 == 0 {
                dross_rt::println!(
                    "audio-lease: AP88 low at {}ns after the last deadline; periods={k} unmuted={unmuted}",
                    now as i64 - last_deadline as i64
                );
                break;
            }
            if now > watch_until(last_deadline) {
                say("CUTOFF FAIL: AP88 still high 60 ms after the deadline; REVOKE");
                let _ = sys::audio_cutoff_revoke(cutoff, epoch);
                break;
            }
            if serving {
                service.poll();
            }
            if !feed(&mut out, if mixing { Some(&mut service) } else { None }, tx.ptr) {
                renewing = false;
            }
            let ring = r(fifo.ch, ad::REPORT_RING);
            if ring & (1 << 10) != 0 {
                say("sense ring error; no renewal");
                renewing = false;
            }
            if ring & (1 << 8) == 0 && renewing {
                let slot = (k % sense::PERIODS as u64) * sense::PERIOD_BYTES;
                civac(rx.ptr + slot, sense::PERIOD_BYTES);
                let samples = unsafe {
                    core::slice::from_raw_parts((rx.ptr + slot) as *const i16, (sense::PERIOD_BYTES / 2) as usize)
                };
                let stats = sense::stats(samples);
                let untouched = samples.iter().filter(|&&v| v == FILL).count();
                // The sample clock may run slightly fast against the system clock:
                // stamps are nominal 48 kHz boundaries, so never describe a
                // capture as complete before its nominal end. Bounded; a larger
                // drift needs the NCO trimmed and fails closed until then.
                let nominal_end = sense::capture(anchor, k).1;
                let detected = sys::clock();
                let early = nominal_end.saturating_sub(detected);
                min_late = min_late.min(detected.saturating_sub(nominal_end));
                if early > 30_000_000 {
                    dross_rt::println!("audio-lease: sample clock {early} ns ahead of nominal at period {}; no renewal", k + 1);
                    transient |= renewing;
                    renewing = false;
                    continue;
                }
                // Sleep the bulk of a long wait; spin only the last millisecond.
                if early > 2_000_000 {
                    sleep((early - 1_000_000) / 1_000_000);
                }
                while sys::clock() < nominal_end {
                    core::hint::spin_loop();
                }
                max_early = max_early.max(early);
                let decision = client
                    .chunk(k * sense::FRAMES, samples, sys::clock())
                    .and_then(|()| client.prepare(&mut fifo, sys::clock()))
                    .and_then(|req| client.send(&model, req))
                    .and_then(|()| client.receive(&model));
                let modeled = sys::clock();
                let mut gain_mask = 0u64;
                let mut gain_values = [(0u8, 0u8); 4];
                let mut latch_values = [codec::Latches::default(); 4];
                for (i, &(bus, address)) in AMPS.iter().enumerate() {
                    let mut delay = |ms: u64| sleep(ms);
                    let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                        (&mut self.controllers[bus], &mut delay);
                    if let Ok(g) = codec::gains(&mut a, address) {
                        if g.0 == dvc && (g.1 >> 1) & 0x1f == codec::AMP_LEVEL {
                            gain_mask |= 1 << i;
                        }
                        gain_values[i] = g;
                    }
                    match codec::latches(&mut a, address) {
                        Ok(l) => latch_values[i] = l,
                        Err(_) => gain_mask &= !(1 << i),
                    }
                }
                let observed = sys::clock();
                // The block is in the model request: refill, clean and republish the span.
                unsafe { core::slice::from_raw_parts_mut((rx.ptr + slot) as *mut i16, samples.len()).fill(FILL) };
                civac(rx.ptr + slot, sense::PERIOD_BYTES);
                let republished = client.publish_one(&mut fifo, sys::clock());
                k += 1;
                let attenuation = decision.as_ref().map(|d| d.0.attenuation_mb);
                let limits = attenuation.as_ref().ok().copied();
                let sensed = stats.as_ref().is_some_and(live);
                let faulted = latch_values.iter().any(|l| l.faulted());
                let quiet = attenuation.as_ref().is_ok_and(|a| admits(dvc, a));
                // Sound only while the model limits nothing: it starts limiting at 120 °C
                // estimated coil or magnet temperature, 20 °C below t_limit (PROTECTION.md).
                let may_unmute = attenuation.as_ref().is_ok_and(|a| a.iter().all(|&limit| limit >= 0));
                let routine = if serving { k % QUIET_EVERY == 0 } else { k % LOG_EVERY == 0 || k == TONE_PERIODS + 1 };
                let verbose = k <= 4 || routine;
                if serving && routine {
                    dross_rt::println!(
                        "audio-service: period {k} streams={} writes={} volume={:?}",
                        service.mixer.streams(),
                        service.writes,
                        service.mixer.volume
                    );
                }
                if k % LOG_EVERY == 0 {
                    if routine {
                        dross_rt::println!(
                            "audio-lease: period {k} sample clock ahead of nominal by up to {max_early} ns; behind by at least {min_late} ns"
                        );
                    }
                    // Rate-match the sample clock to the system clock: each stamp is
                    // nominal, so a lag that only grew (slow clock) would reach the
                    // model's decision budget (then 20 ms) after about two hours, and a lead
                    // (fast clock) the 30 ms bound after about six. The rate words
                    // change in place; the divider and enable stay as they are.
                    let switch = if nco_slow { min_late > LATE_HIGH_NS } else { min_late < LATE_LOW_NS };
                    if switch {
                        nco_slow = !nco_slow;
                        let image = if nco_slow { slow } else { nominal };
                        for (i, v) in image.words().into_iter().enumerate().take(3) {
                            w(n, 4 + 4 * i as u64, v);
                        }
                        dross_rt::println!(
                            "audio-lease: period {k} NCO {} (lag {min_late} ns)",
                            if nco_slow { "trimmed slow" } else { "back to nominal" }
                        );
                    }
                    min_late = u64::MAX;
                }
                if verbose { dross_rt::println!(
                    "audio-lease: period {k} unmuted={unmuted} untouched={untouched} model={attenuation:?} model_ns={} gains={gain_values:x?} mask={gain_mask:#x} latches={:x?} sense={stats:?} margin={}ns",
                    modeled - now,
                    latch_values.map(|l| l.raw),
                    last_deadline as i64 - observed as i64
                ); }
                let decision = match decision {
                    Ok(d) if sensed && quiet && !faulted && gain_mask == 15 && republished.is_ok() => d,
                    other => {
                        dross_rt::println!(
                            "audio-lease: no renewal at period {k} (model {:?}, live {sensed}, faulted {faulted}, gains {gain_mask:#x}, republish {republished:?}); muting, kernel cut follows",
                            other.as_ref().map(|d| d.0.attenuation_mb)
                        );
                        transient |= renewing && other.is_err() && sensed && !faulted && gain_mask == 15;
                        renewing = false;
                        for &(bus, address) in &AMPS {
                            let mut delay = |ms: u64| sleep(ms);
                            let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                                (&mut self.controllers[bus], &mut delay);
                            let _ = codec::set_volume(&mut a, address, codec::DVC_MUTE);
                        }
                        continue;
                    }
                };
                let stamp = decision.0.stamp;
                let f = op::Feedback {
                    sequence: stamp.sequence,
                    command_serial: stamp.sequence,
                    started_ns: stamp.capture_started_ns,
                    completed_ns: stamp.capture_completed_ns,
                    gains_observed_ns: observed,
                    gain_mask,
                };
                match sys::audio_cutoff_renew(cutoff, epoch, &f) {
                    Ok(d) => {
                        if verbose {
                            dross_rt::println!("audio-lease: renewed {k} deadline=+{}ns", d - observed);
                        }
                        last_deadline = d;
                        // Past the window's tight first renewal: transfers may now sleep.
                        SLEEP_POLLS.store(true, core::sync::atomic::Ordering::Relaxed);
                    }
                    Err(e) => {
                        dross_rt::println!("audio-lease: RENEW {k} refused {e:?}");
                        transient |= renewing;
                        renewing = false;
                        continue;
                    }
                }
                // The headphone codec shares I2C3 with two amplifiers: after this period's
                // renewal, its reset released, ID and tip sense. If it doesn't answer, the
                // controller restarts for the amplifiers before the next period.
                if k == 12 && self.jack_view.is_some() {
                    jack = self.jack_probe(1);
                    if !jack {
                        let fresh = self.pin_snapshot().ok().and_then(|p| p.validate(Bus::I2c3).ok());
                        if fresh.and_then(|p| self.controllers[1].initialize(p).ok()).is_none() {
                            say("I2C3 could not restart after the headphone codec");
                        }
                    }
                }
                // Plug state about once a second, after this period's renewal.
                if jack && k % 12 == 0 && k > 12 {
                    match self.controllers[1].read_byte16(crate::jack::ADDRESS, crate::jack::TSRS_PLUG_STATUS) {
                        Ok(v) => {
                            // The raw status on every change, until real plugging pins its encoding.
                            if plug_raw != Some(v) {
                                dross_rt::println!("audio-lease: headphone plug status {v:#04x} (tip {:?})", crate::jack::tip(v));
                                plug_raw = Some(v);
                            }
                            let now_tip = crate::jack::tip(v);
                            if now_tip.is_some() && now_tip != tip {
                                dross_rt::println!(
                                    "audio-lease: headphones {}",
                                    if now_tip == Some(true) { "plugged in" } else { "unplugged" }
                                );
                                tip = now_tip;
                            }
                        }
                        Err(e) => {
                            dross_rt::println!("audio-lease: headphone plug read failed {e:?}; no more plug reads");
                            jack = false;
                            let fresh = self.pin_snapshot().ok().and_then(|p| p.validate(Bus::I2c3).ok());
                            if fresh.and_then(|p| self.controllers[1].initialize(p).ok()).is_none() {
                                say("I2C3 could not restart after the headphone read");
                            }
                        }
                    }
                }
                if unmuted && !may_unmute {
                    // The model asks for attenuation: mute until it clears. Renewal goes on.
                    for &(bus, address) in &AMPS {
                        let mut delay = |ms: u64| sleep(ms);
                        let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                            (&mut self.controllers[bus], &mut delay);
                        if codec::set_volume(&mut a, address, codec::DVC_MUTE).is_err() {
                            renewing = false;
                        }
                    }
                    dvc = codec::DVC_MUTE;
                    unmuted = false;
                    held = true;
                    dross_rt::println!("audio-lease: period {k} model limits {limits:?} mB; muted until they clear");
                } else if !unmuted && !may_unmute {
                    if !held {
                        say("the model limits the speakers; staying muted until it doesn't");
                        held = true;
                    }
                } else if !unmuted {
                    held = false;
                    // Test boots: a low-level tone in every TX period. Service
                    // boots: the mixer fills each span from here on.
                    if serving {
                        mixing = true;
                    } else {
                        let frames = unsafe {
                            core::slice::from_raw_parts_mut(tx.ptr as *mut [i32; 4], tx_bytes / 16)
                        };
                        sp::tone(frames, TONE_AMPLITUDE);
                        civac(tx.ptr, tx_bytes as u64);
                    }
                    for &(bus, address) in &AMPS {
                        let mut delay = |ms: u64| sleep(ms);
                        let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                            (&mut self.controllers[bus], &mut delay);
                        let mode = codec::activate(&mut a, address, UNMUTE_DVC);
                        dross_rt::println!("audio-lease: amp {address:#04x} unmuted at DVC {UNMUTE_DVC:#x}: {mode:x?}");
                        if mode.is_err() {
                            renewing = false;
                        }
                    }
                    dvc = UNMUTE_DVC;
                    unmuted = true;
                }
                if unmuted && !serving && k == TONE_PERIODS {
                    // Silence from here on; the amplifiers stay active.
                    unsafe { core::ptr::write_bytes(tx.ptr as *mut u8, 0, tx_bytes) };
                    civac(tx.ptr, tx_bytes as u64);
                    say("tone ends; amplifiers stay active on silence");
                }
                if !serving && observed >= anchor + LEASE_NS {
                    dross_rt::println!("audio-lease: planned stop after {k} model-gated periods; kernel cut follows");
                    renewing = false;
                }
            }
            // Wake for the next capture's end (its nominal end plus 1 ms; the clock runs at
            // most a few ms behind), then poll each ms until its report is in. Between, wake
            // every 5 ms while applications stream (their writes wait for an answer), 20 ms
            // while not renewing (the 60 ms cut watch) and otherwise not at all: about 12
            // wakes a second at idle instead of 1000.
            let due = sense::capture(anchor, k).1 + 1_000_000;
            let cap = if service.mixer.streams() > 0 { 5 } else if !renewing { 20 } else { 100 };
            let now = sys::clock();
            sleep(if due > now { ((due - now) / 1_000_000).clamp(1, cap) } else { 1 });
        }
        match sys::audio_cutoff_query(cutoff, epoch) {
            Ok(s) => dross_rt::println!(
                "audio-lease: cut phase={} error={} deadline={} start=+{}ns done=+{}ns reason={} writes={}/{}",
                s.phase,
                s.error,
                s.last_deadline_ns,
                s.low_started_ns as i64 - s.last_deadline_ns as i64,
                s.low_completed_ns as i64 - s.last_deadline_ns as i64,
                s.reserved[0],
                s.low_writes,
                s.high_writes
            ),
            Err(e) => dross_rt::println!("audio-lease: QUERY {e:?}"),
        }
        // AP88 is already low.
        to_boot_state(admac, mca, nco);
        say("transport stopped; buffers and domain retained");
        let _retained = (client, model);
        // A stop hands the applications' streams to the next run. After a protection
        // failure there is no speaker path: close them so clients see PeerClosed rather
        // than a service that stops answering, and wait for init to ask for a stop.
        let recover = transient && serving && supervisor.supervised() && supervisor.start() < RECOVERIES;
        if recover {
            say("timing failure: ending this run for a fresh lease");
        }
        let streams = if stopping || recover { service.take_opened() } else { alloc::vec::Vec::new() };
        let volume = service.mixer.volume;
        drop(service);
        while !stopping && !recover {
            sleep(1000);
            stopping = supervisor.stop_requested();
        }
        // Let the last bursts land, then hand the still-mapped domain and buffers on.
        sleep(5);
        match handover::give(supervisor, &space, &tx, &rx, volume, &streams) {
            Ok(()) => say("stopped; DMA domain and buffers handed to the next run"),
            Err(e) => say(&alloc::format!("stopped without a handoff: {e:?}")),
        };
        true
    }
}

/// What a stopping run leaves the next: the SIO DART domain (its mappings stay live)
/// and the two buffers with their device addresses, then the system volume and the
/// applications' streams. Typed (`service::Writer`): a handoff that doesn't read back
/// whole is refused and the next run starts cold.
mod handover {
    extern crate alloc;
    use audiod::stream::Volume;
    use dross_abi::vm;
    use dross_rt::{Handle, pci::{DmaBuffer, DmaSpace}, service::{Handoff, Reader, Service, Writer}, sys};
    const MAGIC: &[u8; 16] = b"j413-audio-dma-3";
    const GRANULE: u64 = 16384;

    pub fn give(
        s: &Service,
        space: &DmaSpace,
        tx: &DmaBuffer,
        rx: &DmaBuffer,
        volume: Volume,
        streams: &[Handle],
    ) -> Result<(), dross_abi::Error> {
        let mut w = Writer::default();
        w.bytes(MAGIC).u64(space.next());
        w.u64(tx.iova).u64(tx.len as u64).u64(rx.iova).u64(rx.len as u64);
        w.u64(volume.level as u64).u64(volume.muted as u64);
        w.handle(space.domain()).handle(tx.mem).handle(rx.mem);
        w.u64(streams.len() as u64);
        for &h in streams {
            w.handle(h);
        }
        s.stopped(&w.bytes, &w.handles)
    }
    /// The domain and buffers, the system volume and the applications' streams, or
    /// None (start cold) unless every field reads back and the sizes match.
    pub fn adopt(
        h: &Handoff,
        tx_bytes: usize,
        rx_bytes: usize,
    ) -> Option<(DmaSpace, DmaBuffer, DmaBuffer, Volume, alloc::vec::Vec<Handle>)> {
        let mut r = Reader::new(h);
        if r.bytes()? != MAGIC {
            return None;
        }
        let next = r.u64()?;
        let tx = (r.u64()?, r.u64()?);
        let rx = (r.u64()?, r.u64()?);
        let (level, muted) = (r.u64()?, r.u64()?);
        if tx.1 != (tx_bytes as u64).next_multiple_of(GRANULE)
            || rx.1 != (rx_bytes as u64).next_multiple_of(GRANULE)
            || level > 100
            || muted > 1
        {
            return None;
        }
        let (domain, tx_mem, rx_mem) = (r.handle()?, r.handle()?, r.handle()?);
        let count = r.u64()?;
        let mut streams = alloc::vec::Vec::new();
        for _ in 0..count {
            streams.push(r.handle()?);
        }
        if !r.done() {
            return None;
        }
        let view = |mem: Handle, (iova, len): (u64, u64)| {
            let ptr = sys::vm_map(mem, 0, len, 0, vm::READ | vm::WRITE).ok()?;
            Some(DmaBuffer { mem, domain, ptr, iova, len: len as usize })
        };
        let volume = Volume { level: level as u8, muted: muted == 1 };
        Some((DmaSpace::adopt(domain, GRANULE, next).ok()?, view(tx_mem, tx)?, view(rx_mem, rx)?, volume, streams))
    }
}
