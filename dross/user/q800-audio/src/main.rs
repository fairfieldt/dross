//! q800-audio: the QEMU Quadra 800's Apple Sound Chip (ASC/EASC) as a restartable audio service.
//!
//! Bootstrap handles: `audio` (the kernel's 8 KiB ASC device Memory at 0x50014000), `services` (the broker
//! admin connection for the `audio` service), and optionally `control` (settingsd's volume endpoint).
//!
//! The ASC is QEMU's built-in `apple-sound-chip`: FIFO A/B hold stereo unsigned 8-bit samples at 22257 Hz,
//! 0x80 is silence, and reading `FIFOIRQ` returns and clears the two FIFOs' half/empty status. The service
//! runs the shared Dross `PROTOCOL_AUDIO` version 2 (audiod::provider): applications open streams through the
//! broker and write 48 kHz S16 LE stereo, the mixer applies the system volume, and this driver resamples to
//! the ASC's fixed 22257 Hz U8 rate. On stop it clears the chip's mode, resets both FIFOs, lowers its IRQ
//! and zeroes its volume before exiting, so a new build can take the same grant without a reboot.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::collections::VecDeque;
use audiod::provider::Provider;
use audiod::stream::Volume;
use dross_abi::{Error, vm};
use dross_rt::{
    Handle, bootstrap::Bootstrap, println,
    service::{self, Service},
    sys,
};

dross_rt::main!(main, stack = 32 << 10);

const PAGE: u64 = 4096;
const ASC_SIZE: u64 = 0x2000;
const FIFO_A: usize = 0x000;
const FIFO_B: usize = 0x400;
const VERSION: usize = 0x800;
const MODE: usize = 0x801;
const FIFO_MODE: usize = 0x803;
const FIFO_IRQ: usize = 0x804;
const VOLUME: usize = 0x806;
const EXT_A: usize = 0xf00;
const EXT_B: usize = 0xf20;
const EXT_INTCTRL: usize = 0x9;
/// EASC VERSION register value; the original ASC reads 0.
const EASC_VERSION: u8 = 0xb0;
/// QEMU's `asc.c` generates at this fixed rate (the CLOCK register does not change it).
const ASC_RATE: u64 = 22257;
/// Source (audiod protocol) rate.
const RATE: u64 = 48_000;
/// Q16 source frames per ASC frame: 48000 / 22257, rounded.
const STEP: u32 = (((RATE << 16) + ASC_RATE / 2) / ASC_RATE) as u32;
/// Frames generated per FIFO refill. From <= 511 in either FIFO, adding at most 480 stays below the
/// 1024-byte FIFO and clears the chip's half-full status, so one refill can never write past full.
const CHUNK: usize = 480;
/// Source frames mixed per refill request.
const SOURCE_CHUNK: usize = 256;
const STOP_BIT: u64 = 1;
const CONTROL_BIT: u64 = 2;
const PROVIDER_BIT: u64 = 4;
const POLL_MS: u64 = 5;
/// Playback runs a second after the last stream closes, then the chip is quiesced.
const IDLE_NS: u64 = 1_000_000_000;
const HANDOFF: u64 = 0x4153_4331; // "ASC1"

fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("q800-audio: failed {error:?}");
            1
        }
    }
}

fn run(boot: Handle) -> sys::Result<()> {
    let b = Bootstrap::read(boot)?;
    let mut supervisor = Service::from(&b);
    let device = b.handle("audio").ok_or(Error::BadHandle)?;
    if sys::mem_size(device)? < ASC_SIZE {
        return Err(Error::InvalidArgs);
    }
    let base = sys::vm_map(device, 0, ASC_SIZE, 0, vm::READ | vm::WRITE)? as usize;
    let notify = sys::notify_create()?;
    if let Some(stop) = supervisor.stop_channel() {
        sys::channel_bind(stop, notify, STOP_BIT)?;
    }
    let mut control = b.handle("control");
    if let Some(channel) = control {
        sys::channel_bind(channel, notify, CONTROL_BIT)?;
    }
    let admin = b.handle("services").ok_or(Error::BadHandle)?;
    let start = supervisor.start();
    let volume = supervisor.handoff().and_then(|handoff| {
        let mut r = service::Reader::new(&handoff);
        if r.u64()? != HANDOFF {
            return None;
        }
        let level = r.u64()?.min(100) as u8;
        let muted = r.u64()? != 0;
        r.done().then_some(Volume { level, muted })
    });
    let mut asc = Asc::new(base);
    asc.init();
    println!(
        "q800-audio: {} version {:#04x} at {:#010x}, run {start} ready",
        if asc.easc { "EASC" } else { "ASC" },
        asc.version,
        base
    );
    let mut provider = Provider::register(admin, start > 1, notify, PROVIDER_BIT).inspect_err(|error| {
        println!("q800-audio: no `audio` registration: {error:?}");
    })?;
    println!("q800-audio: broker registration ready");
    provider.mixer.in_hardware = false;
    provider.mixer.volume = volume.unwrap_or(Volume::DEFAULT);
    let kind = loop {
        if let Some(kind) = supervisor.stop_kind() {
            break kind;
        }
        provider.serve();
        if let Some(channel) = control {
            if !provider.control(channel, |_volume| Ok::<(), Error>(())) {
                control = None;
            }
        }
        asc.pump(&mut provider, sys::clock());
        let _ = sys::notify_wait(notify, sys::after_ms(POLL_MS));
    };
    let volume = provider.mixer.volume;
    asc.quiesce();
    println!("q800-audio: stopped (run {start}); ASC quiet, volume {} muted {}", volume.level, volume.muted);
    if kind == dross_rt::service::Stop::Next {
        let mut w = service::Writer::default();
        w.u64(HANDOFF).u64(volume.level as u64).u64(volume.muted as u64);
        match supervisor.stopped(&w.bytes, &w.handles) {
            Ok(()) => {}
            Err(error) => println!("q800-audio: handoff refused ({error:?}); next run starts at default volume"),
        }
    }
    Ok(())
}

struct Asc {
    base: usize,
    version: u8,
    easc: bool,
    active: bool,
    seeded: bool,
    idle_since: Option<u64>,
    phase: u32,
    source: VecDeque<[i16; 2]>,
}

impl Asc {
    fn new(base: usize) -> Self {
        Self {
            base,
            version: 0,
            easc: false,
            active: false,
            seeded: false,
            idle_since: None,
            phase: 0,
            source: VecDeque::with_capacity(SOURCE_CHUNK + 4),
        }
    }
    fn read(&self, offset: usize) -> u8 {
        // SAFETY: the kernel delegated the ASC's two MMIO pages to this process; accesses are volatile bytes.
        unsafe { ((self.base + offset) as *const u8).read_volatile() }
    }
    fn write(&self, offset: usize, value: u8) {
        // SAFETY: as `read`; these are the chip's single-byte registers and FIFO ports.
        unsafe { ((self.base + offset) as *mut u8).write_volatile(value) }
    }
    /// Identify the chip and put it in a known quiet state before serving.
    fn init(&mut self) {
        self.version = self.read(VERSION);
        self.easc = self.version == EASC_VERSION;
        if self.easc {
            // Raw FIFO mode (0) and no FIFO half-full interrupt. The driver polls FIFOIRQ instead.
            self.write(EXT_A + 0x8, 0);
            self.write(EXT_B + 0x8, 0);
            self.write(EXT_A + EXT_INTCTRL, 0);
            self.write(EXT_B + EXT_INTCTRL, 0);
        }
        self.write(FIFO_MODE, 0x80);
        self.write(MODE, 0);
        let _ = self.read(FIFO_IRQ);
    }
    fn activate(&mut self) {
        self.write(MODE, 0);
        self.write(FIFO_MODE, 0x80);
        let _ = self.read(FIFO_IRQ);
        // Full hardware volume; audiod's mixer applies the system volume in software.
        self.write(VOLUME, 0xff);
        self.write(MODE, 1); // FIFO mode enables the audio backend
        self.phase = 0;
        self.source.clear();
        self.active = true;
        self.seeded = false;
        self.idle_since = None;
    }
    /// Stop the chip's output, clear both FIFOs and drop pending status/IRQ. Safe to repeat.
    fn quiesce(&mut self) {
        self.write(MODE, 0);
        self.write(FIFO_MODE, 0x80);
        let _ = self.read(FIFO_IRQ);
        self.write(VOLUME, 0);
        self.phase = 0;
        self.source.clear();
        self.active = false;
        self.seeded = false;
        self.idle_since = None;
    }
    fn pump(&mut self, provider: &mut Provider, now: u64) {
        if !self.active {
            if provider.streams() == 0 {
                return;
            }
            self.activate();
        }
        if provider.streams() == 0 {
            match self.idle_since {
                Some(since) if now.saturating_sub(since) >= IDLE_NS => {
                    self.quiesce();
                    return;
                }
                None => self.idle_since = Some(now),
                _ => {}
            }
        } else {
            self.idle_since = None;
        }
        self.top_up(provider);
    }
    /// Keep both FIFOs as full as their half-full status allows. Reading FIFOIRQ returns and clears
    /// bit 0 (FIFO A) and bit 2 (FIFO B) when that FIFO has at most 511 of its 1024 bytes.
    fn top_up(&mut self, provider: &mut Provider) {
        let mut a = [0u8; CHUNK];
        let mut b = [0u8; CHUNK];
        let mut rounds = 0;
        loop {
            let status = self.read(FIFO_IRQ);
            let room = (status & 0x05) == 0x05;
            if !room && self.seeded {
                break;
            }
            self.produce(provider, &mut a, &mut b);
            let mut i = 0;
            while i < CHUNK {
                self.write(FIFO_A, a[i]);
                self.write(FIFO_B, b[i]);
                i += 1;
            }
            self.seeded = true;
            rounds += 1;
            if rounds >= 3 {
                break;
            }
        }
    }
    /// Resample the provider's 48 kHz S16 mixer output to 22257 Hz U8 stereo (0x80 silence).
    fn produce(&mut self, provider: &mut Provider, a: &mut [u8], b: &mut [u8]) {
        let mut pcm = [0u8; SOURCE_CHUNK * 4];
        for out in 0..a.len() {
            loop {
                let i = (self.phase >> 16) as usize;
                if self.source.len() > i + 1 {
                    break;
                }
                provider.mix_s16(&mut pcm);
                for frame in pcm.chunks_exact(4) {
                    let left = i16::from_le_bytes([frame[0], frame[1]]);
                    let right = i16::from_le_bytes([frame[2], frame[3]]);
                    self.source.push_back([left, right]);
                }
            }
            let i = (self.phase >> 16) as usize;
            let frac = i64::from(self.phase & 0xffff);
            let [l0, r0] = self.source[i];
            let [l1, r1] = self.source[i + 1];
            let l = i64::from(l0) + (((i64::from(l1) - i64::from(l0)) * frac) >> 16);
            let r = i64::from(r0) + (((i64::from(r1) - i64::from(r0)) * frac) >> 16);
            a[out] = ((l >> 8).clamp(-128, 127) + 128) as u8;
            b[out] = ((r >> 8).clamp(-128, 127) + 128) as u8;
            self.phase = self.phase.wrapping_add(STEP);
            let consumed = (self.phase >> 16) as usize;
            if consumed != 0 {
                for _ in 0..consumed {
                    self.source.pop_front();
                }
                self.phase &= 0xffff;
            }
        }
    }
}

const _: () = assert!(PAGE * 2 == ASC_SIZE);
const _: () = assert!(CHUNK <= 511 && 511 + CHUNK < 1023);
