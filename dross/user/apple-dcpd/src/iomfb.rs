// SPDX-License-Identifier: GPL-2.0-or-later
//! The DCP's IOMFB endpoint, driven as Asahi Linux 6ba0637d drives it for
//! 13.5 firmware (drivers/gpu/drm/apple/iomfb_template.c): start, the boot
//! callbacks, power-on, a mode set from the panel's TimingElements, then swaps
//! that carry the surface and the backlight and complete at the frame.
use super::{Dcp, Result, Shared};
use alloc::{boxed::Box, vec, vec::Vec};
use apple_dcp::{
    Shared as _, dict,
    iomfb::{self, Context, Event, Method, Rpc, Surface, callback, request},
};
use dross_abi::dma;
use dross_rt::{Handle, bootstrap::Bootstrap, pci::DmaBuffer, println, service, sys};

/// A display register the DCP asks for by index, and where iBoot's tables
/// already map it for the DCP (zero if they don't).
#[derive(Clone, Copy, Debug)]
struct Register {
    base: u64,
    size: u64,
    iova: u64,
}
/// T8112's display clock (Asahi t8112.dtsi clk_disp0).
const DISPLAY_CLOCK: u64 = 533_333_328;
/// Where apple,bw-scratch puts the bandwidth scratch word in register 4.
const SCRATCH: u64 = 0x5d8;
/// Largest property dictionary accepted from the DCP.
const MAX_DICTIONARY: usize = 1 << 20;

pub struct Iomfb {
    shm: DmaBuffer,
    rpc: Rpc,
    registers: [Option<Register>; 5],
    /// Buffers the DCP asked for, by descriptor; kept for as long as this service lives.
    buffers: Vec<(u32, DmaBuffer)>,
    /// The PIODMA stream's domain, adopted when the DCP first maps a buffer there.
    piodma: Option<Handle>,
    piodma_device: Option<(Handle, u64)>,
    descriptors: u32,
    chunks: Vec<u8>,
    pub modes: Vec<dict::Mode>,
    pub scale: u64,
    pub nits: Option<u32>,
    started: bool,
    powered: bool,
    mode_set: Option<u32>,
    mode_state: Option<u32>,
    swap: Option<Box<[u8; iomfb::SWAP_SUBMIT]>>,
    submitted: Option<u32>,
    failed: Option<&'static str>,
    pub completed: u32,
    pub completions: u64,
}

/// The display registers the DCP may ask for, from the service's values.
fn registers(b: &Bootstrap) -> [Option<Register>; 5] {
    core::array::from_fn(|n| {
        let value = |key: &str| b.value_u64(&alloc::format!("disp-{n}-{key}"));
        Some(Register { base: value("base")?, size: value("size")?, iova: value("iova")? })
    })
}

impl Iomfb {
    fn shared(&self) -> Shared<'_> {
        Shared(&self.shm)
    }
    fn call(&mut self, dcp: &Dcp, method: Method, input: &[u8], out_len: usize) -> Result<()> {
        let word = self
            .rpc
            .call(&mut Shared(&self.shm), method, input, out_len)
            .map_err(|_| "IOMFB call does not fit")?;
        dcp.rt.send(iomfb::ENDPOINT, word);
        Ok(())
    }
    fn answer(&mut self, dcp: &Dcp, context: Context, output: &[u8]) -> Result<()> {
        let word = self
            .rpc
            .answer(&mut Shared(&self.shm), context, output)
            .map_err(|_| "IOMFB answer without a callback")?;
        dcp.rt.send(iomfb::ENDPOINT, word);
        Ok(())
    }
    fn read(&self, at: usize, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        self.shared().read(at, &mut bytes);
        bytes
    }

    /// True between commands and swaps: nothing of ours is waiting on the DCP, so the session can be handed over.
    pub fn idle(&self) -> bool {
        !self.rpc.busy() && self.submitted.is_none()
    }

    /// What the next run needs to carry on with the running session: the shared memory, the buffers the DCP
    /// was given (which it keeps using), the PIODMA domain and where the session stands. Call only when idle.
    pub fn hand_over(&self, w: &mut service::Writer) {
        w.u64(self.shm.iova).u64(self.shm.len as u64).handle(self.shm.mem);
        w.u64(self.buffers.len() as u64);
        for (descriptor, buffer) in &self.buffers {
            w.u64(*descriptor as u64).u64(buffer.iova).u64(buffer.len as u64).handle(buffer.mem);
        }
        match self.piodma {
            Some(domain) => w.u64(1).handle(domain),
            None => w.u64(0),
        };
        let mode = dict::best(&self.modes).copied().unwrap_or_default();
        w.u64(mode.id as u64).u64(mode.color as u64).u64(mode.width as u64).u64(mode.height as u64);
        w.u64(mode.refresh as u64).u64(mode.score as u64);
        w.u64(self.descriptors as u64).u64(self.scale).u64(self.nits.map_or(u64::MAX, |n| n as u64));
        w.u64(self.mode_set.map_or(u64::MAX, |m| m as u64)).u64(self.completed as u64).u64(self.completions);
    }

    /// The session an earlier run handed over (`hand_over`), on a DCP that is already started, powered and
    /// in its mode. None if the handoff is not one this build reads.
    pub fn resume(r: &mut service::Reader, b: &Bootstrap) -> Option<Self> {
        let domain = |r: &mut service::Reader| -> Option<(u64, usize, Handle)> {
            Some((r.u64()?, usize::try_from(r.u64()?).ok()?, r.handle()?))
        };
        let (iova, len, mem) = domain(r)?;
        // DmaBuffer::adopt needs the domain only to describe the buffer; the DCP's own is already mapped.
        let shm = DmaBuffer::adopt(mem, Handle(0), iova, len).ok()?;
        let mut buffers = Vec::new();
        for _ in 0..r.u64()? {
            let descriptor = u32::try_from(r.u64()?).ok()?;
            let (iova, len, mem) = domain(r)?;
            buffers.push((descriptor, DmaBuffer::adopt(mem, Handle(0), iova, len).ok()?));
        }
        let piodma = if r.u64()? == 1 { Some(r.handle()?) } else { None };
        let small = |v: u64| u32::try_from(v).ok();
        let mode = dict::Mode {
            id: small(r.u64()?)?,
            color: small(r.u64()?)?,
            width: small(r.u64()?)?,
            height: small(r.u64()?)?,
            refresh: small(r.u64()?)?,
            score: r.u64()? as i64,
        };
        let descriptors = small(r.u64()?)?;
        let scale = r.u64()?;
        let nits = small(r.u64()?);
        let mode_set = small(r.u64()?);
        let completed = small(r.u64()?)?;
        let completions = r.u64()?;
        Some(Self {
            shm,
            rpc: Rpc::default(),
            registers: registers(b),
            buffers,
            piodma,
            piodma_device: b.handle("piodma-dma").zip(b.value_u64("piodma-device")),
            descriptors,
            chunks: Vec::new(),
            modes: vec![mode],
            scale,
            nits,
            started: true,
            powered: true,
            mode_set,
            mode_state: mode_set,
            swap: None,
            submitted: None,
            failed: None,
            completed,
            completions,
        })
    }

    /// Start the endpoint and run it through boot, start and power-on, then
    /// set the panel's best mode.
    pub fn start(dcp: &mut Dcp, b: &Bootstrap) -> Result<Self> {
        let registers = registers(b);
        for (n, register) in registers.iter().enumerate() {
            if let Some(Register { base, size, iova }) = register {
                println!("dcp: display register {n}: {base:#x}+{size:#x} at {iova:#x}");
            }
        }
        let shm = dcp.rt.allocate(iomfb::SHMEM, dma::READ | dma::WRITE);
        let mut this = Self {
            shm,
            rpc: Rpc::default(),
            registers,
            buffers: Vec::new(),
            piodma: None,
            piodma_device: b.handle("piodma-dma").zip(b.value_u64("piodma-device")),
            // Descriptor IDs start at 1: the DCP takes 0 as a failed allocation (Asahi dcp.c
            // reserves it; results/apple-m2/m2-dcp/probe-3f/run-1).
            descriptors: 1,
            chunks: Vec::new(),
            modes: Vec::new(),
            scale: 0,
            nits: None,
            started: false,
            powered: false,
            mode_set: None,
            mode_state: None,
            swap: None,
            submitted: None,
            failed: None,
            completed: 0,
            completions: 0,
        };
        let start = sys::clock();
        dcp.rt
            .send(0, (5 << 52) | ((iomfb::ENDPOINT as u64) << 32) | 2);
        dcp.rt
            .send(iomfb::ENDPOINT, iomfb::set_shmem(this.shm.iova));
        this.wait(dcp, 5000, |s| s.started, "IOMFB start")?;
        println!(
            "dcp: IOMFB started in {} ms",
            (sys::clock() - start) / 1_000_000
        );
        let start = sys::clock();
        this.call(dcp, Method::SetDisplayDevice, &request::u32(0), 4)?;
        this.wait(dcp, 10_000, |s| s.powered, "IOMFB power-on")?;
        println!(
            "dcp: IOMFB powered on in {} ms",
            (sys::clock() - start) / 1_000_000
        );
        let mode = *dict::best(&this.modes).ok_or("no timing modes from the DCP")?;
        println!(
            "dcp: IOMFB mode {}x{} at {}.{:02} Hz: timing {} colour {}",
            mode.width,
            mode.height,
            mode.refresh >> 16,
            (mode.refresh & 0xffff) * 100 >> 16,
            mode.id,
            mode.color
        );
        let start = sys::clock();
        this.call(
            dcp,
            Method::SetDigitalOutMode,
            &request::digital_out_mode(mode.color, mode.id),
            4,
        )?;
        // The firmware gives a mode set about 8 s, as Asahi notes.
        this.wait(dcp, 8500, |s| s.mode_state.is_some(), "IOMFB mode set")?;
        println!(
            "dcp: IOMFB mode set in {} ms, status {:#x}",
            (sys::clock() - start) / 1_000_000,
            this.mode_set.unwrap()
        );
        Ok(this)
    }

    /// Show `surface` (none clears to black), optionally changing the
    /// backlight, and return once the DCP reports the swap complete.
    pub fn swap(
        &mut self,
        dcp: &mut Dcp,
        surface: Option<&Surface>,
        clear: bool,
        backlight: Option<u32>,
    ) -> Result<u32> {
        if self.rpc.busy() || self.submitted.is_some() {
            return Err("a swap is still in flight");
        }
        let mut req = Box::new([0u8; iomfb::SWAP_SUBMIT]);
        iomfb::swap_submit(0, surface, clear, backlight, &mut req);
        self.swap = Some(req);
        self.failed = None;
        self.call(
            dcp,
            Method::SwapStart,
            &request::SWAP_START,
            request::SWAP_START_OUT,
        )?;
        self.wait(
            dcp,
            200,
            |s| s.submitted.is_some() || s.failed.is_some(),
            "swap start",
        )?;
        if let Some(error) = self.failed {
            return Err(error);
        }
        let id = self.submitted.unwrap();
        // The first swap also clears the other surfaces after a mode set; later
        // ones complete at the next refresh. Bounded well under the client's 1 s.
        self.wait(
            dcp,
            250,
            |s| (s.submitted.is_none() && !s.rpc.busy()) || s.failed.is_some(),
            "swap completion",
        )?;
        if let Some(error) = self.failed {
            return Err(error);
        }
        Ok(id)
    }

    /// Pump the DCP until `done` or `ms` pass.
    fn wait(
        &mut self,
        dcp: &mut Dcp,
        ms: u64,
        done: impl Fn(&Self) -> bool,
        what: &'static str,
    ) -> Result<()> {
        let deadline = sys::after_ms(ms);
        loop {
            self.pump(dcp)?;
            if done(self) {
                return Ok(());
            }
            if sys::clock() > deadline {
                println!("dcp: {what} timed out after {ms} ms");
                return Err("IOMFB timed out");
            }
            // The mailbox interrupt wakes this at the reply; polling, it looks every 100 us as before.
            dcp.idle(deadline.min(sys::clock().saturating_add(crate::BACKSTOP_NS)));
        }
    }

    /// Handle everything the DCP has sent.
    pub fn pump(&mut self, dcp: &mut Dcp) -> Result<()> {
        dcp.pump()?;
        while let Some(word) = dcp.iomfb.pop_front() {
            let event = self.rpc.receive(&mut Shared(&self.shm), word);
            match event {
                Ok(Event::Initialized) => {
                    println!("dcp: IOMFB initialized");
                    self.call(dcp, Method::StartSignal, &[], 4)?;
                }
                Ok(Event::Returned { method, at, output }) => {
                    self.returned(dcp, method, at, output)?
                }
                Ok(Event::Callback {
                    context,
                    id,
                    at,
                    input,
                    output,
                }) => self.callback(dcp, context, id, at, input, output)?,
                Err(error) => {
                    println!("dcp: IOMFB message {word:#x} refused: {error:?}");
                    return Err("IOMFB protocol error");
                }
            }
        }
        Ok(())
    }

    /// The next step of whichever sequence `method` belongs to.
    fn returned(&mut self, dcp: &mut Dcp, method: Method, at: usize, output: usize) -> Result<()> {
        let out = self.read(at, output);
        let word = |at: usize| {
            out.get(at..at + 4)
                .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
        };
        match method {
            // D120's boot sequence, then its answer.
            Method::SetCreateDfb => self.call(dcp, Method::CreateDefaultFb, &[], 4),
            Method::CreateDefaultFb => self.call(dcp, Method::SetupVideoLimits, &[], 0),
            Method::SetupVideoLimits => {
                self.call(dcp, Method::FlushSupportsPower, &request::u32(1), 0)
            }
            Method::FlushSupportsPower => {
                self.call(dcp, Method::LateInitSignal, &request::u32(1), 4)
            }
            Method::LateInitSignal => self.call(dcp, Method::SetDisplayRefreshProperties, &[], 4),
            Method::SetDisplayRefreshProperties => {
                println!("dcp: IOMFB boot done");
                self.answer(dcp, Context::Callback, &[1])
            }
            // Calls made inside D100, D206 and D207.
            Method::SetTemperatureHint => self.answer(dcp, Context::Callback, &[]),
            Method::PmuServiceMatched | Method::BacklightServiceMatched => {
                self.answer(dcp, Context::Callback, &[1])
            }
            // After start_signal.
            Method::StartSignal => self.call(
                dcp,
                Method::GetColorRemapMode,
                &request::color_remap_mode(),
                request::COLOR_REMAP_MODE_OUT,
            ),
            Method::GetColorRemapMode => {
                self.call(dcp, Method::VideoPowerSavings, &request::u32(0), 4)
            }
            Method::VideoPowerSavings => self.call(dcp, Method::FirstClientOpen, &[], 0),
            Method::FirstClientOpen => self.call(dcp, Method::IsMainDisplay, &[], 4),
            Method::IsMainDisplay => {
                println!("dcp: IOMFB main display {}", word(0));
                self.started = true;
                Ok(())
            }
            Method::SetDisplayDevice => self.call(
                dcp,
                Method::SetPowerState,
                &request::set_power_state(true),
                request::SET_POWER_STATE_OUT,
            ),
            Method::SetPowerState => {
                self.powered = true;
                Ok(())
            }
            Method::SetDigitalOutMode => {
                // The firmware's verdict is not documented anywhere we have; read the state back.
                self.mode_set = Some(word(0));
                self.call(
                    dcp,
                    Method::GetDigitalOutState,
                    &request::DIGITAL_OUT_STATE,
                    request::DIGITAL_OUT_STATE_OUT,
                )
            }
            Method::GetDigitalOutState => {
                let (state, status) = request::digital_out_state(&out);
                println!("dcp: IOMFB digital out state {state:#x}, status {status:#x}");
                self.mode_state = Some(state);
                Ok(())
            }
            Method::SwapStart => {
                let (id, status) = request::swap_id(&out);
                let Some(mut req) = self.swap.take() else {
                    return Err("swap started without a request");
                };
                if status != 0 {
                    println!("dcp: swap_start status {status:#x}");
                    self.failed = Some("swap start refused");
                    return Ok(());
                }
                req[80..84].copy_from_slice(&id.to_le_bytes());
                self.submitted = Some(id);
                self.call(dcp, Method::SwapSubmit, &req[..], request::SWAP_SUBMIT_OUT)
            }
            Method::SwapSubmit => {
                let status = request::swap_status(&out);
                if status != 0 {
                    println!(
                        "dcp: swap {} refused, status {status:#x}",
                        self.submitted.unwrap_or(0)
                    );
                    self.submitted = None;
                    self.failed = Some("swap refused");
                }
                Ok(())
            }
            other => {
                println!("dcp: IOMFB {other:?} returned");
                Ok(())
            }
        }
    }

    fn callback(
        &mut self,
        dcp: &mut Dcp,
        context: Context,
        id: u16,
        at: usize,
        input: usize,
        output: usize,
    ) -> Result<()> {
        let input = self.read(at, input);
        match callback::kind(id) {
            callback::Kind::Bool(value) => self.answer(dcp, context, &[value as u8]),
            callback::Kind::Zero => self.answer(dcp, context, &[0; 4]),
            callback::Kind::Nothing => self.answer(dcp, context, &[]),
            // Answered when the nested calls return.
            callback::Kind::Boot => self.call(dcp, Method::SetCreateDfb, &[], 0),
            callback::Kind::PmuMatched => self.call(dcp, Method::SetTemperatureHint, &[], 4),
            callback::Kind::PmuMatched2 => self.call(dcp, Method::PmuServiceMatched, &[], 4),
            callback::Kind::BacklightMatched => {
                self.call(dcp, Method::BacklightServiceMatched, &[], 4)
            }
            callback::Kind::Host(id) => {
                let answer = self.host(dcp, id, &input)?;
                self.answer(dcp, context, &answer)
            }
            callback::Kind::Unknown => {
                // Asahi never answers these, which leaves the DCP waiting.
                // Answer zeros and say so.
                println!(
                    "dcp: IOMFB unknown callback D{id:03}, {} bytes in, {output} out",
                    input.len()
                );
                self.answer(dcp, context, &[])
            }
        }
    }

    /// Callbacks that need something from the host.
    fn host(&mut self, dcp: &mut Dcp, id: u16, input: &[u8]) -> Result<Vec<u8>> {
        Ok(match id {
            3 => {
                let scratch = self.registers[4].map_or(0, |r| r.base + SCRATCH);
                callback::rt_bandwidth_answer(scratch).to_vec()
            }
            6 => vec![0; 28],
            112 => vec![1],
            114 => callback::tiling_state_answer().to_vec(),
            124 => callback::read_edt_answer(input).to_vec(),
            126 => {
                let length = callback::prop_length(input) as usize;
                if length > MAX_DICTIONARY || !self.chunks.is_empty() {
                    println!("dcp: IOMFB property dictionary of {length} bytes refused");
                    vec![0]
                } else {
                    self.chunks = vec![0; length];
                    vec![1]
                }
            }
            127 => match callback::prop_chunk(input) {
                Some((offset, data)) if offset + data.len() <= self.chunks.len() => {
                    self.chunks[offset..offset + data.len()].copy_from_slice(data);
                    vec![1]
                }
                _ => vec![0],
            },
            128 => {
                let key = callback::prop_key(input);
                let chunks = core::mem::take(&mut self.chunks);
                println!(
                    "dcp: IOMFB dictionary {:?}, {} bytes",
                    core::str::from_utf8(key).unwrap_or("?"),
                    chunks.len()
                );
                if key == b"TimingElements" {
                    let mut modes = [dict::Mode::default(); 32];
                    match dict::timing_modes(&chunks, &mut modes) {
                        Ok(n) => {
                            for m in &modes[..n] {
                                println!(
                                    "dcp: timing {} {}x{} {}.{:02} Hz colour {} score {:#x}",
                                    m.id,
                                    m.width,
                                    m.height,
                                    m.refresh >> 16,
                                    (m.refresh & 0xffff) * 100 >> 16,
                                    m.color,
                                    m.score
                                );
                            }
                            self.modes = modes[..n].to_vec();
                        }
                        Err(error) => println!("dcp: TimingElements unreadable: {error:?}"),
                    }
                }
                vec![1]
            }
            129 => callback::allocate_bandwidth_answer(input).to_vec(),
            201 => {
                // Map a buffer the DCP allocated into PIODMA's stream at the same address.
                let id = callback::piodma_buffer(input);
                let mapped = self.map_piodma(id);
                println!("dcp: IOMFB map_piodma {id}: {mapped:x?}");
                match mapped {
                    Ok(dva) => callback::map_buf_answer(dva, 0).to_vec(),
                    Err(_) => callback::map_buf_answer(0, 22).to_vec(),
                }
            }
            202 => Vec::new(),
            209 => (sys::clock() / 1_000_000).to_le_bytes().to_vec(),
            300 => {
                let (property, value) = callback::property(input);
                if property == callback::NITS {
                    self.nits = Some(value);
                    println!("dcp: IOMFB backlight {value} (scale {})", self.scale);
                }
                Vec::new()
            }
            401 => vec![0; 12],
            406 => Vec::new(),
            408 => DISPLAY_CLOCK.to_le_bytes().to_vec(),
            411 => {
                let index = callback::map_reg_index(input);
                let register = self.registers.get(index as usize).copied().flatten();
                println!("dcp: IOMFB map_reg {index}: {register:x?}");
                match register {
                    Some(r) if r.iova != 0 => {
                        callback::map_reg_answer(r.base, r.size, r.iova, true).to_vec()
                    }
                    _ => callback::map_reg_answer(0, 0, 0, false).to_vec(),
                }
            }
            414 => {
                if let Some(scale) = callback::brightness_scale(input) {
                    self.scale = scale;
                }
                vec![1]
            }
            451 => {
                let size = callback::allocate_size(input);
                let bytes = (size as usize).next_multiple_of(16384);
                if size == 0 || bytes > 64 << 20 {
                    println!("dcp: IOMFB allocate_buffer of {size} bytes refused");
                    vec![0; 28]
                } else {
                    let buffer = dcp.rt.allocate(bytes, dma::READ | dma::WRITE);
                    let id = self.descriptor();
                    println!("dcp: IOMFB buffer {id}: {size} bytes at {:#x}", buffer.iova);
                    let answer =
                        callback::allocate_answer(0, buffer.iova, size.next_multiple_of(4096), id);
                    self.buffers.push((id, buffer));
                    answer.to_vec()
                }
            }
            452 => {
                let (paddr, size) = callback::map_physical_request(input);
                let size = size.next_multiple_of(4096);
                // Only display registers, as Asahi bounds it, and only where iBoot mapped them.
                let found = self.registers.iter().flatten().copied().find(|r| {
                    r.iova != 0
                        && paddr >= r.base
                        && paddr
                            .checked_add(size)
                            .is_some_and(|end| end <= r.base + r.size)
                });
                println!("dcp: IOMFB map_physical {paddr:#x}+{size:#x}: {found:x?}");
                match found {
                    Some(r) => {
                        let id = self.descriptor();
                        callback::map_physical_answer(r.iova + (paddr - r.base), size, id).to_vec()
                    }
                    None => vec![0; 20],
                }
            }
            454 => vec![1],
            576 => {
                println!("dcp: IOMFB hotplug connected={}", callback::hotplug(input));
                Vec::new()
            }
            589 => {
                let id = callback::swap_complete_id(input);
                self.completed = id;
                self.completions += 1;
                if self.submitted == Some(id) {
                    self.submitted = None;
                }
                Vec::new()
            }
            591 | 592 => Vec::new(),
            593 => {
                println!("dcp: IOMFB backlight messages enabled");
                Vec::new()
            }
            _ => {
                println!("dcp: IOMFB host callback D{id:03} unhandled");
                Vec::new()
            }
        })
    }
    fn map_piodma(&mut self, id: u64) -> Result<u64> {
        let (_, buffer) = self
            .buffers
            .iter()
            .find(|(d, _)| *d as u64 == id)
            .ok_or("no such buffer")?;
        if self.piodma.is_none() {
            let (authority, device) = self.piodma_device.ok_or("no PIODMA authority")?;
            let handle = sys::raw(
                dross_abi::sys::DMA_DOMAIN_CREATE,
                [authority.0 as u64, device, 0, 0, 0, 0],
            )
            .map_err(|_| "PIODMA DART adoption")?;
            self.piodma = Some(Handle(handle as u32));
        }
        // The DCP keeps using it until it says so; it stays mapped for this service's life.
        sys::dma_map(
            self.piodma.unwrap(),
            buffer.mem,
            0,
            buffer.len as u64,
            buffer.iova,
            dma::READ | dma::WRITE,
        )
        .map_err(|_| "PIODMA mapping")?;
        Ok(buffer.iova)
    }
    fn descriptor(&mut self) -> u32 {
        let id = self.descriptors;
        self.descriptors += 1;
        id
    }
}
