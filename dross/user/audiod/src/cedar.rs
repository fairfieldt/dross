//! Cedar's HDMI audio on five (the HiFive Unmatched): the `audio` service played through the Radeon's HDA function
//! (1002:aa68, function 1 beside the GPU), as an init `service`.
//!
//! pcid gives the function; the board has no IOMMU, so DMA is physical (`@resource/dma-physical`) and the controller
//! is reset before bus mastering goes on. No interrupt: one continuous output is polled. The display side, the
//! encoder's audio packets for the attached sink, belongs to gpud, which this asks over `@hdmi` (`crate::afmt`). It
//! stays on across this service's restarts; only HDA stops with a run. Programs reach the service through the broker
//! (`@services`: the `audio` registration, crate::factory), as on every platform.
use crate::{afmt, hdmi, native::Controller, provider::Provider};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, pci::{Device, DmaSpace, Pci}, println, service::Service, sys};

/// 48 kHz S16 stereo: 10 ms a period, 16 periods round.
const PERIOD_BYTES: u32 = 1920;
const PERIODS: u32 = 16;
/// How far ahead of the controller the ring is kept: 80 ms.
const AHEAD_BYTES: u32 = 8 * PERIOD_BYTES;
const NOTIFY_SERVE: u64 = 1;
const NOTIFY_STOP: u64 = 2;

/// The HDA function's command register, as pcid let it be written: memory decoding, and bus mastering only around a
/// run of the controller.
struct Function {
    device: Device,
}

impl Function {
    fn command(&self) -> sys::Result<u32> {
        self.device.config_read(4, 2)
    }
    fn set_master(&self, on: bool) -> sys::Result<()> {
        let command = self.command()?;
        let command = if on { command | 6 } else { (command | 2) & !4 };
        self.device.config_write(4, 2, command | 0x400)?;
        // Read back: the stop proves bus mastering off before the buffers go back.
        if (self.command()? & 4 != 0) == on { Ok(()) } else { Err(Error::NoResources) }
    }
    /// AA68 snoops: PCIe Device Control's No Snoop Enable stays clear while it owns coherent DMA.
    fn snoop(&self) -> sys::Result<()> {
        let mut at = self.device.config_read(0x34, 1)? as u16 & 0xfc;
        for _ in 0..48 {
            if at < 0x40 {
                return Ok(());
            }
            let header = self.device.config_read(at, 4)?;
            if header & 0xff == 0x10 {
                let control = self.device.config_read(at + 8, 2)?;
                self.device.config_write(at + 8, 2, control & !0x800)?;
                return if self.device.config_read(at + 8, 2)? & 0x800 == 0 { Ok(()) } else { Err(Error::NoResources) };
            }
            at = (header >> 8) as u16 & 0xfc;
        }
        Ok(())
    }
}

/// The codec route that plays to the HDMI pin.
struct Output {
    codec: u8,
    group: hdmi::Group,
    route: hdmi::Route,
}

fn output(controller: &mut Controller, function: &Function) -> sys::Result<Output> {
    let report = controller.probe(|| function.set_master(true))?;
    report.codecs.into_iter().find_map(|codec| {
        let address = codec.address;
        codec.report.groups.into_iter().find_map(|group| {
            let route = group.pcm_routes().into_iter().next()?;
            Some(Output { codec: address, group, route })
        })
    }).ok_or(Error::NotFound)
}

/// One request to gpud's AFMT; the status and, for START, the sink's CTA block.
fn afmt(channel: Handle, op: u8) -> sys::Result<(i32, [u8; afmt::CTA_BYTES])> {
    sys::channel_write(channel, &[op], &[])?;
    let mut reply = [0u8; 4 + afmt::CTA_BYTES];
    // gpud answers once it has brought the card up, which takes seconds after both start.
    let (n, _) = sys::channel_read(channel, &mut reply, &mut [], sys::after_ms(120_000))?;
    if n < 4 {
        return Err(Error::InvalidArgs);
    }
    let status = i32::from_le_bytes(reply[..4].try_into().unwrap());
    Ok((status, reply[4..].try_into().unwrap()))
}

pub fn run(b: &Bootstrap) -> sys::Result<()> {
    let service = Service::from(b);
    let hdmi_channel = b.handle("hdmi").ok_or(Error::BadHandle)?;
    let admin = b.handle("services").ok_or(Error::BadHandle)?;
    let authority = b.handle("resource/dma-physical").ok_or(Error::BadHandle)?;
    let pci = Pci::with_timeout(b.handle("pci").ok_or(Error::BadHandle)?, 5_000);
    // The display side first: gpud answers once Cedar is up (the HDA function is touched only after), and says whether
    // the attached sink takes audio.
    let (status, cta) = afmt(hdmi_channel, afmt::START)?;
    let sink = match status {
        0 => hdmi::cta(&cta).map_err(|_| Error::InvalidArgs)?,
        _ => {
            println!("audiod: the display gave no HDMI audio ({status}); no `audio` until a monitor that takes it");
            // Exiting would only start it again: wait for init's stop.
            let wake = sys::notify_create()?;
            if let Some(stop) = service.stop_channel() {
                sys::channel_bind(stop, wake, NOTIFY_STOP)?;
            }
            while !service.stop_requested() {
                let _ = sys::notify_wait(wake, dross_rt::FOREVER);
            }
            return Ok(());
        }
    };
    let bdf = pci.find(0x1002, 0xaa68, 0)?;
    let device = pci.open(bdf)?;
    let function = Function { device };
    // Memory decoding only: bus mastering waits for the controller's reset (Controller::probe).
    function.set_master(false)?;
    function.snoop()?;
    let mmio = function.device.map_bar(0)?;
    // SAFETY: this run owns the function (pcid OPEN) with bus mastering off; the authority is the board's physical DMA,
    // and `stop` proves bus mastering off before the buffers go back.
    let mut controller = unsafe { Controller::new(mmio, DmaSpace::trusted_physical(authority)) };
    let stopped = |controller: &mut Controller, function: &Function| {
        let result = controller.stop(|| function.set_master(false));
        println!("audiod: HDA stopped ({})", if result.is_ok() { "DMA off and reclaimed" } else { "not proven; DMA kept" });
        result
    };
    let started = (|| {
        let output = output(&mut controller, &function)?;
        if !sink.pcm48_stereo16 {
            return Err(Error::WrongType);
        }
        // SAFETY: gpud programmed the encoder's audio for this sink (START), and keeps it until a STOP, which this
        // never sends while the ring runs.
        unsafe { controller.start_ring(output.codec, &output.group, &output.route, &sink, PERIODS, PERIOD_BYTES)? };
        println!("audiod: HDMI audio on {} (codec {}, pin {:#x}), {} speakers", dross_rt::pci::bdf_string(bdf), output.codec,
            output.route.pin, sink.speakers);
        Ok(())
    })();
    if let Err(error) = started {
        println!("audiod: HDMI audio did not start: {error:?}");
        let _ = stopped(&mut controller, &function);
        return Err(error);
    }
    let notify = sys::notify_create()?;
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, NOTIFY_STOP)?;
    }
    let mut provider = match Provider::register(admin, service.start() > 1, notify, NOTIFY_SERVE) {
        Ok(provider) => provider,
        Err(error) => {
            println!("audiod: no `audio` registration: {error:?}");
            let _ = controller.stop_ring();
            let _ = stopped(&mut controller, &function);
            return Err(error);
        }
    };
    println!("service ready");
    let bytes = controller.ring_bytes();
    let mut write_at = 0u32;
    // What the controller had read at the last look: everything it has played since is made silence, so if this run
    // stalls the ring plays what was written ahead (80 ms) once, then silence, never the same sound round and round.
    let mut played_to = 0u32;
    let silence = alloc::vec![0u8; bytes as usize];
    let mut scratch = alloc::vec![0u8; AHEAD_BYTES as usize];
    let (mut underruns, mut played) = (0u64, 0u64);
    let result = loop {
        let _ = sys::notify_wait(notify, sys::after_ms(5));
        if service.stop_requested() {
            println!("audiod: stopping (run {}): {played} frames of streams played, {underruns} underruns", service.start());
            break Ok(());
        }
        provider.serve();
        let position = match controller.ring_position() {
            Ok(position) => position,
            Err(error) => {
                println!("audiod: the HDMI stream failed: {error:?}");
                break Err(error);
            }
        };
        let consumed = (position + bytes - played_to) % bytes;
        if consumed > 0 {
            controller.ring_write(played_to, &silence[..consumed as usize]);
            played_to = position;
        }
        let mut ahead = (write_at + bytes - position) % bytes;
        // Further ahead than this run ever writes: the controller passed what was written (this run was held up).
        if ahead > AHEAD_BYTES + PERIOD_BYTES {
            underruns += 1;
            write_at = (position + PERIOD_BYTES) % bytes;
            ahead = PERIOD_BYTES;
        }
        if ahead < AHEAD_BYTES {
            let n = ((AHEAD_BYTES - ahead) & !3) as usize;
            played += provider.mix_s16(&mut scratch[..n]) as u64;
            controller.ring_write(write_at, &scratch[..n]);
            write_at = (write_at + n as u32) % bytes;
        }
    };
    let ring = controller.stop_ring();
    let stop = stopped(&mut controller, &function);
    result.and(ring).and(stop)
}
