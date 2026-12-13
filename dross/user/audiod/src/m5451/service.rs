//! audiod on the ALi M5451, as an init `service` on the Sony VAIO: the `audio` service programs play through (the
//! broker registration on `@services`, crate::provider) and `microphone` with `microphone/state` (on `@microphone`,
//! crate::capture::server), and the system volume's `control` endpoint (settingsd's `volume`), applied in the codec.
//!
//! pcid gives the function; the machine has no IOMMU, so the rings are in physical memory (`@resource/dma-physical`)
//! and the controller is reset with bus mastering off before any ring runs (ARCHITECTURE.md 2.6). Its interrupt is
//! line 9, which every PCI function and the ACPI SCI share: each wake reads and clears the M5451's own state first
//! and answers the line at once, so the others wait as little as possible.
//!
//! A stop request quiets the codec, stops every channel, turns bus mastering off and proves it (`shut_down`), then
//! gives the rings' memory back; for a next run it hands over the volume and the microphone's endpoints, so a
//! recording program's endpoint stays open across the restart (it reads the gap as dropped frames). Playback
//! streams end with the run and their programs open new ones (audiod::playback).
use super::*;
use crate::ac97::{self, Codec};
use crate::capture::server::Server;
use crate::provider::Provider;
use crate::stream::{self as st, Volume};
use dross_rt::{
    bootstrap::Bootstrap,
    deadline::Deadline,
    pci::{Device, DmaBuffer, DmaSpace, Pci},
    port::Ports,
    protocol::vaio_sleep::{Gate, Op, Status},
    println,
    service::{self, Service, Stop},
    sys,
};

const IRQ: u64 = 1;
const SERVE: u64 = 2;
const STOP_BIT: u64 = 4;
const CONTROL: u64 = 8;
const MIC: u64 = 16;
const S3: u64 = 32;
/// The handoff's first word.
const HANDOFF: u64 = u64::from_le_bytes(*b"m5451v1\0");
/// Playback runs on this long after the last stream closes, then stops (and bus mastering with it).
const IDLE_NS: u64 = 1_000_000_000;
/// Half a ring: the time between the ring's interrupts.
const HALF_RING_NS: u64 = RING_FRAMES as u64 / 2 * 1_000_000_000 / crate::RATE as u64;
/// The microphone's one channel.
const MICROPHONES: usize = 1;

/// The function's ports, configuration space (through pcid) and DMA memory, as `Bus`.
struct Hardware {
    ports: Ports,
    device: Device,
    memory: Option<DmaBuffer>,
}

impl Bus for Hardware {
    fn read8(&mut self, port: u16) -> u8 {
        self.ports.read8(port)
    }
    fn write8(&mut self, port: u16, value: u8) {
        self.ports.write8(port, value)
    }
    fn read16(&mut self, port: u16) -> u16 {
        self.ports.read16(port)
    }
    fn read32(&mut self, port: u16) -> u32 {
        self.ports.read32(port)
    }
    fn write32(&mut self, port: u16, value: u32) {
        self.ports.write32(port, value)
    }
    fn config_read(&mut self, offset: u16, width: u8) -> Result<u32, Error> {
        self.device.config_read(offset, width)
    }
    fn config_write(&mut self, offset: u16, width: u8, value: u32) -> Result<(), Error> {
        self.device.config_write(offset, width, value)
    }
    fn pause(&mut self, us: u32) {
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(sys::clock() + us as u64 * 1_000));
    }
    fn memory_base(&self) -> u32 {
        self.memory.as_ref().map_or(0, |memory| memory.iova as u32)
    }
    fn memory_write(&mut self, at: u32, bytes: &[u8]) {
        if let Some(memory) = &self.memory {
            memory.slice()[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
        }
    }
    fn memory_read(&mut self, at: u32, out: &mut [u8]) {
        if let Some(memory) = &self.memory {
            out.copy_from_slice(&memory.slice()[at as usize..at as usize + out.len()]);
        }
    }
}

/// What an earlier run handed over: the volume, when its microphones went off, and the capture service.
struct Handed {
    volume: Volume,
    stopped: u64,
    server: Option<Server>,
}

fn take_over(handoff: &service::Handoff) -> Option<Handed> {
    let mut r = service::Reader::new(handoff);
    if r.u64()? != HANDOFF {
        return None;
    }
    let volume = Volume { level: r.u64()?.min(100) as u8, muted: r.u64()? != 0 };
    let stopped = r.u64()?;
    let server = if r.u64()? != 0 { Some(Server::resume(&mut r, MICROPHONES)?) } else { None };
    r.done().then_some(Handed { volume, stopped, server })
}

/// A run with nothing to serve waits for init's stop: exiting would only start it again at once.
fn wait_for_stop(supervisor: &Service, owner: Option<dross_rt::Handle>, absent: Option<&Pci>) -> sys::Result<()> {
    let wake = sys::notify_create()?;
    if let Some(stop) = supervisor.stop_channel() {
        sys::channel_bind(stop, wake, STOP_BIT)?;
    }
    let mut gate = Gate::default();
    if let Some(ch) = owner {
        sys::channel_bind(ch, wake, S3)?;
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
                println!("audiod: suspend endpoint: {error:?}");
            }
        }
        if !gate.parked() && supervisor.stop_kind().is_some() {
            break;
        }
        let _ = sys::notify_wait(wake, dross_rt::FOREVER);
    }
    Ok(())
}

pub fn run(b: &Bootstrap) -> sys::Result<()> {
    let mut supervisor = Service::from(b);
    let owner = b.handle("s3-owner");
    let control = b.handle("control");
    let pci = Pci::with_timeout(b.handle("pci").ok_or(Error::BadHandle)?, 5_000);
    let bdf = match pci.find(VENDOR, DEVICE, 0) {
        Ok(bdf) => bdf,
        Err(error) => {
            println!("audiod: no ALi M5451 ({error:?}): no `audio` or `microphone` here");
            // settingsd hears there is no volume to set.
            if let Some(control) = control {
                let _ = sys::close(control);
            }
            return wait_for_stop(&supervisor, owner, (error == Error::NotFound).then_some(&pci));
        }
    };
    let device = pci.open(bdf)?;
    let revision = device.config_read(8, 1)? as u8;
    let subsystem = device.config_read(0x2c, 4)?;
    // I/O decoding on (Linux turns it on where the firmware left it off); bus mastering waits for the reset.
    let command = device.config_read(4, 2)?;
    device.config_write(4, 2, (command | 1) & !4)?;
    let ports = device.io_bar(0)?;
    if ports.count() < PORTS {
        println!("audiod: the M5451's BAR 0 has {:#x} ports, not {PORTS:#x}", ports.count());
        return Err(Error::OutOfRange);
    }
    let name = dross_rt::pci::bdf_string(bdf);
    let authority = b.handle("resource/dma-physical").ok_or(Error::BadHandle)?;
    let mut controller = Controller::new(Hardware { ports, device, memory: None }, revision);
    let reset = controller.reset()?;
    println!("audiod: ALi M5451 revision {revision:02x} at {name}, subsystem {subsystem:08x}, ports {:#x}; link control \
              {:#010x}, SCTRL {:#010x} (primary codec {})", controller.bus.ports.base(), reset.link_control, reset.sctrl,
             if reset.codec_ready() { "ready" } else { "not ready" });
    // SAFETY: this run owns the function (pcid OPEN) and has just reset it with bus mastering off; `shut_down` proves
    // bus mastering off and the rings still before the memory goes back.
    let mut space = unsafe { DmaSpace::trusted_physical(authority) };
    let memory = space.alloc(MEMORY_BYTES as usize)?;
    if memory.iova + MEMORY_BYTES as u64 > DMA_LIMIT {
        println!("audiod: DMA memory at {:#x}, beyond the M5451's 31 bits", memory.iova);
        return Err(Error::OutOfRange);
    }
    controller.bus.memory = Some(memory);
    let mut handed = supervisor.handoff().and_then(|handoff| {
        let handed = take_over(&handoff);
        if handed.is_none() {
            println!("audiod: the last run's handoff does not read; starting cold");
        }
        handed
    });
    let volume = handed.as_ref().map_or(Volume::DEFAULT, |h| h.volume);
    let mut codec = match Codec::open(&mut controller.codec(), volume) {
        Ok(codec) => codec,
        Err(error) => {
            println!("audiod: no codec answered on the AC-link ({error:?}, SCTRL {:#010x}): no `audio` or `microphone`",
                     controller.bus.read32(reg::SCTRL));
            let _ = stop(&mut controller, &mut space, None);
            if let Some(control) = control {
                let _ = sys::close(control);
            }
            return wait_for_stop(&supervisor, owner, None);
        }
    };
    println!("audiod: codec {:08x} ({}), capabilities {:#06x}, extended {:#06x}, master {} steps, headphone {}, {}",
             codec.vendor, ac97::name(codec.vendor), codec.capabilities, codec.extended, codec.master_steps,
             codec.headphone_steps.map_or(alloc::string::String::from("none"), |steps| alloc::format!("{steps} steps")),
             if codec.ready { "every section ready" } else { "sections not all ready" });

    let notify = sys::notify_create()?;
    let mut gate = Gate::default();
    if let Some(ch) = owner {
        sys::channel_bind(ch, notify, S3)?;
    }
    let irq = controller.bus.device.enable_msi(notify, IRQ)?;
    if let Some(stop) = supervisor.stop_channel() {
        sys::channel_bind(stop, notify, STOP_BIT)?;
    }
    if let Some(control) = control {
        sys::channel_bind(control, notify, CONTROL)?;
    }
    let mut provider = Provider::register(b.handle("services").ok_or(Error::BadHandle)?, supervisor.start() > 1, notify, SERVE)
        .inspect_err(|error| println!("audiod: no `audio` registration: {error:?}"))?;
    provider.mixer.in_hardware = true;
    provider.mixer.volume = volume;
    let mut mic = match (handed.as_mut().and_then(|h| h.server.take()), b.handle("microphone")) {
        (Some(mut server), _) => {
            // The microphone was off from the last run's stop until now: a capturing session reads it as dropped.
            let stopped = handed.as_ref().map_or(0, |h| h.stopped);
            server.captures.gap(sys::clock().saturating_sub(stopped) * crate::RATE as u64 / 1_000_000_000);
            println!("audiod: capture service carried over, {} sessions capturing", server.captures.capturing());
            Some(server)
        }
        (None, Some(admin)) => match Server::register(admin, MICROPHONES, supervisor.start() > 1) {
            Ok(server) => Some(server),
            Err(error) => {
                println!("audiod: no `microphone` registration: {error:?}");
                None
            }
        },
        (None, None) => None,
    };
    if let Some(server) = &mut mic {
        server.bind(notify, MIC)?;
    }
    // A run that doesn't know the volume (the last one crashed) asks settingsd for it: an answer that refused has it
    // sent again (settingsd's `audio`).
    if handed.is_none() && supervisor.start() > 1 {
        if let Some(control) = control {
            let _ = sys::channel_write(control, &st::reply(0, Error::ShouldWait as i32, 0, volume), &[]);
        }
    }
    println!("service ready");

    let mut control = control;
    let mut samples = alloc::vec::Vec::new();
    let mut idle_since: Option<u64> = None;
    let mut timer_wakes = 0u64;
    let result: sys::Result<Stop> = loop {
        // The device first, and the shared line answered at once.
        if !gate.parked() {
            controller.interrupt();
        }
        let _ = irq.ack();
        if let Some(ch) = owner {
            if let Err(error) = gate.poll(ch, |request| {
                let restoring = matches!(request.op, Op::Cancel | Op::Wake);
                let in_use = provider.streams() != 0 || mic.as_ref().is_some_and(|m| m.captures.capturing() != 0);
                if !restoring && !controller.can_park(&codec, in_use) {
                    println!("audiod: suspend refused: playback or capture active, or codec not ready");
                    return Status::Refused;
                }
                let ports = controller.bus.ports.base();
                if let Err(error) = controller.idle_mapping(ports) {
                    println!("audiod: suspend {:?}: idle PCI mapping not verified ({error:?})", request.op);
                    return if restoring { Status::Uncertain } else { Status::Refused };
                }
                let result = match request.op {
                    Op::Check => Ok(()),
                    Op::Park => controller.park(&mut codec),
                    Op::Cancel | Op::Wake => controller.unpark(&mut codec, provider.mixer.volume),
                };
                match result {
                    Ok(()) => Status::Done,
                    Err(error) => {
                        println!("audiod: suspend {:?} failed: {error:?}", request.op);
                        Status::Uncertain
                    }
                }
            }) {
                println!("audiod: suspend endpoint: {error:?}");
            }
        }
        if gate.parked() {
            // No port I/O or service work while parked. Still answer the other owners of IRQ 9.
            let _ = sys::notify_wait(notify, dross_rt::FOREVER);
            continue;
        }
        if let Some(kind) = supervisor.stop_kind() {
            break Ok(kind);
        }
        provider.serve();
        if let Some(channel) = control {
            let open = provider.control(channel, |volume| codec.set_volume(&mut controller.codec(), volume));
            if !open {
                control = None;
            }
        }
        let now = sys::clock();
        // Playback runs while a stream is open, and a second after.
        let streams = provider.streams() > 0;
        let played = if controller.running(PLAYBACK) {
            controller.refill(|out| provider.mix_s16(out));
            if streams {
                idle_since = None;
                Ok(())
            } else if now.saturating_sub(*idle_since.get_or_insert(now)) >= IDLE_NS {
                idle_since = None;
                controller.stop_playback()
            } else {
                Ok(())
            }
        } else if streams {
            controller.start_playback(|out| provider.mix_s16(out))
        } else {
            Ok(())
        };
        if let Err(error) = played {
            println!("audiod: playback failed: {error:?}");
            break Err(error);
        }
        let mut next_watch = None;
        if let Some(server) = &mut mic {
            server.poll();
            let wanted = server.captures.capturing() > 0;
            if wanted && !controller.running(CAPTURE) {
                let started = codec.capture(&mut controller.codec(), true).and_then(|()| controller.start_capture());
                match started {
                    Ok(()) => println!("audiod: microphone on ({} capturing)", server.captures.capturing()),
                    Err(error) => {
                        println!("audiod: microphone not started: {error:?}");
                        server.captures.stop_all();
                        let _ = codec.capture(&mut controller.codec(), false);
                    }
                }
            } else if !wanted && controller.running(CAPTURE) {
                let stopped = controller.stop_capture();
                let _ = codec.capture(&mut controller.codec(), false);
                println!("audiod: microphone off");
                if let Err(error) = stopped {
                    break Err(error);
                }
            }
            if controller.running(CAPTURE) {
                samples.clear();
                controller.take(&mut samples);
                server.captures.push(&samples);
            }
            server.watches();
            next_watch = server.captures.next_watch();
        }
        // Wait for the next interrupt, a program's request or init. A running ring interrupts every half ring; the
        // timer is only for one that didn't (counted, for the log), for the idle stop and for a held watch.
        let running = controller.running(PLAYBACK) || controller.running(CAPTURE);
        let mut deadline = if running { now + HALF_RING_NS + 10_000_000 } else { dross_rt::FOREVER };
        if let Some(since) = idle_since {
            deadline = deadline.min(since + IDLE_NS);
        }
        if let Some(watch) = next_watch {
            deadline = deadline.min(watch);
        }
        if sys::notify_wait(notify, deadline) == Err(Error::TimedOut) && running {
            timer_wakes += 1;
        }
    };
    let (ours, others) = controller.interrupts;
    println!("audiod: stopping (run {}): {} frames of streams played, {} underruns; {ours} interrupts were the M5451's, \
              {others} other devices'; {timer_wakes} timer wakes", supervisor.start(), controller.played, controller.underruns);
    let _ = codec.quiet(&mut controller.codec());
    let stopped = stop(&mut controller, &mut space, Some(&irq));
    let kind = result?;
    stopped?;
    if kind == Stop::Next {
        let volume = provider.mixer.volume;
        let mut w = service::Writer::default();
        w.u64(HANDOFF).u64(volume.level as u64).u64(volume.muted as u64).u64(sys::clock()).u64(mic.is_some() as u64);
        if let Some(server) = &mic {
            server.hand_over(&mut w);
        }
        match supervisor.stopped(&w.bytes, &w.handles) {
            // The handles went with the handoff: nothing here may close them.
            Ok(()) => core::mem::forget(mic),
            Err(error) => println!("audiod: handoff refused ({error:?}): the next run starts cold"),
        }
    }
    Ok(())
}

/// Every channel stopped, the interrupt off and bus mastering off, proven, and only then the memory given back.
fn stop(controller: &mut Controller<Hardware>, space: &mut DmaSpace, irq: Option<&dross_rt::pci::IrqEvent>) -> sys::Result<()> {
    let result = controller.shut_down();
    if irq.is_some() {
        let _ = controller.bus.device.disable_irqs();
    }
    let reclaimed = result.and_then(|()| {
        controller.bus.memory = None;
        // SAFETY: shut_down proved bus mastering off and both rings still; nothing here touches the memory again.
        unsafe { space.reclaim_physical_quiescent() }
    });
    println!("audiod: M5451 stopped ({})", match reclaimed {
        Ok(()) => "DMA off and memory given back",
        Err(_) => "not proven; memory kept",
    });
    reclaimed
}
