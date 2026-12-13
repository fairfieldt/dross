// SPDX-License-Identifier: GPL-2.0-only
//! `oscar-watch`: native Dross AArch64 Oscar smartwatch shell binary.
//!
//! Renders the 416x416 round AMOLED watch face, watchOS-style honeycomb app launcher, and hardware
//! demo apps directly to the kernel `@display` framebuffer (both Fossil Gen 6 MDP5 continuous splash
//! and QEMU `virtio-gpu-device,xres=416,yres=416`), communicating with `hoki-pmicd` and `hoki-inputd`.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{
    Handle,
    abi::{io, vm},
    bootstrap::Bootstrap,
    println,
    service::Service,
    sys,
};
use hoki_hw::{
    dsi_brightness::{self, DsiHost},
    protocol::{
        AUDIO_REPLY_BYTES, AudioRequest, AudioTelemetry, INPUT_EVENT_BYTES, InputEvent,
        PMIC_REPLY_BYTES, PmicRequest, PmicTelemetry,
    },
};
use oscar_watch::{
    gfx::{Surface, WATCH_SIZE},
    ui::{Screen, WatchAction, WatchState},
};

dross_rt::main!(main);

const STOP_BIT: u64 = 1;
const INPUT_BIT: u64 = 2;
const FRAME_NS: u64 = 33_333_333; // 30 Hz smooth animation / low power
const TELEMETRY_NS: u64 = 500_000_000; // Refresh PM660 RTC + Fuel Gauge every 500 ms
const AUDIO_FAST_NS: u64 = 100_000_000; // 10 Hz live waveform on Mic screen
const AUDIO_IDLE_NS: u64 = 500_000_000; // 2 Hz background status on other screens

struct Framebuffer {
    base: *mut u32,
    width: usize,
    height: usize,
    stride: usize,
    rgb_swap: bool,
}

impl Framebuffer {
    fn from_boot(boot: &Bootstrap) -> Option<Self> {
        let handle = boot.handle("display")?;
        let width = boot.value_u64("width")? as usize;
        let height = boot.value_u64("height")? as usize;
        let stride = boot.value_u64("stride").unwrap_or(width as u64) as usize;
        let rgb_swap = boot.value("format") == Some("rgb");
        let len = sys::mem_size(handle).ok()?;
        let va = sys::vm_map(handle, 0, len, 0, vm::READ | vm::WRITE).ok()?;
        if width < WATCH_SIZE || height < WATCH_SIZE || stride < width {
            return None;
        }
        Some(Self { base: va as *mut u32, width, height, stride, rgb_swap })
    }

    fn blit_centered(&self, surface: &Surface) {
        let ox = (self.width - WATCH_SIZE) / 2;
        let oy = (self.height - WATCH_SIZE) / 2;
        for y in 0..WATCH_SIZE {
            let dst_row = (oy + y) * self.stride + ox;
            let src_row = y * WATCH_SIZE;
            for x in 0..WATCH_SIZE {
                let mut px = surface.pixels[src_row + x];
                if self.rgb_swap {
                    let r = (px >> 16) & 0xff;
                    let g = (px >> 8) & 0xff;
                    let b = px & 0xff;
                    px = (b << 16) | (g << 8) | r;
                }
                // SAFETY: bounds checked in `from_boot` against mapped display memory.
                unsafe {
                    self.base.add(dst_row + x).write_volatile(px);
                }
            }
        }
        io::device_fence();
    }
}

struct MappedDsi0 {
    base: u64,
    dma_va: u64,
    dma_phys: u32,
}

impl MappedDsi0 {
    fn from_boot(boot: &Bootstrap) -> Option<Self> {
        let res = boot.handle("resource/hoki-dsi0")?;
        let base_pa = boot.value_u64("hoki-dsi0-base")?;
        let size = boot.value_u64("hoki-dsi0-size")?;
        let mem = sys::mem_physical(res, base_pa, size).ok()?;
        let base = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE).ok()?;
        let _ = sys::close(mem);

        let dma_mem = boot.handle("resource/hoki-dsi-dma")?;
        let dma_phys = boot.value_u64("hoki-dsi-dma-base")? as u32;
        let dma_size = boot.value_u64("hoki-dsi-dma-size")?;
        let dma_va = sys::vm_map(dma_mem, 0, dma_size, 0, vm::READ | vm::WRITE).ok()?;
        Some(Self { base, dma_va, dma_phys })
    }
}

impl DsiHost for MappedDsi0 {
    fn read32(&mut self, offset: u64) -> u32 {
        io::device_fence();
        let v = io::read32(self.base + offset);
        io::device_fence();
        v
    }
    fn write32(&mut self, offset: u64, value: u32) {
        io::write32(self.base + offset, value);
        io::device_fence();
    }
    fn write_dma_pkt(&mut self, pkt: [u8; 4]) -> u32 {
        let word = u32::from_le_bytes(pkt);
        unsafe { (self.dma_va as *mut u32).write_volatile(word) };
        io::device_fence();
        self.dma_phys
    }
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

fn send_pmic(pmic_ch: Option<Handle>, req: PmicRequest) -> Option<PmicTelemetry> {
    let ch = pmic_ch?;
    if sys::channel_write(ch, &req.encode(), &[]).is_err() {
        return None;
    }
    let mut buf = [0u8; PMIC_REPLY_BYTES];
    let (n, _) = sys::channel_read(ch, &mut buf, &mut [], sys::after_ms(300)).ok()?;
    PmicTelemetry::decode(&buf[..n])
}

fn send_audio(audio_ch: Option<Handle>, req: AudioRequest) -> Option<AudioTelemetry> {
    let ch = audio_ch?;
    if sys::channel_write(ch, &req.encode(), &[]).is_err() {
        return None;
    }
    let mut buf = [0u8; AUDIO_REPLY_BYTES];
    let (n, _) = sys::channel_read(ch, &mut buf, &mut [], sys::after_ms(120)).ok()?;
    AudioTelemetry::decode(&buf[..n])
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("oscar-watch: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    let Some(fb) = Framebuffer::from_boot(&boot) else {
        println!("oscar-watch: missing or undersized @display grant");
        return 1;
    };
    let pmic_ch = boot.handle("pmic");
    let input_ch = boot.handle("input");
    let audio_ch = boot.handle("audio");
    let mut dsi0 = MappedDsi0::from_boot(&boot);

    println!(
        "oscar-watch: run {} display {}x{} stride {} (pmic={}, input={}, audio={}, dsi0={})",
        service.start(),
        fb.width,
        fb.height,
        fb.stride,
        pmic_ch.is_some(),
        input_ch.is_some(),
        audio_ch.is_some(),
        dsi0.is_some()
    );

    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }
    if let Some(ch) = input_ch {
        let _ = sys::channel_bind(ch, wake, INPUT_BIT);
    }

    let mut state = WatchState::new();
    let mut surface = Surface::new(WATCH_SIZE, WATCH_SIZE);
    if let Some(dsi) = dsi0.as_mut() {
        let ok = dsi_brightness::set_panel_brightness(dsi, dsi_brightness::pct_to_level(state.brightness_pct));
        state.brightness_hw = ok;
        println!("oscar-watch: DSI0 DCS brightness({}%) -> ok={ok}", state.brightness_pct);
    }

    // Pull initial telemetry snapshot before first frame
    if let Some(t) = send_pmic(pmic_ch, PmicRequest::GetTelemetry) {
        state.update_telemetry(t);
    }
    state.render(&mut surface);
    fb.blit_centered(&surface);
    println!("oscar-watch: ready");

    let mut last_ns = sys::clock();
    let mut next_telemetry_ns = last_ns.saturating_add(TELEMETRY_NS);
    let mut next_audio_ns = last_ns.saturating_add(AUDIO_IDLE_NS);
    let mut ev_buf = [0u8; 64];

    loop {
        if service.stop_requested() {
            println!("oscar-watch: stopped cleanly");
            return 0;
        }

        // Drain all queued button & touch input events
        if let Some(ch) = input_ch {
            while let Ok((n, _)) = sys::channel_read(ch, &mut ev_buf, &mut [], 0) {
                if n >= INPUT_EVENT_BYTES
                    && let Some(ev) = InputEvent::decode(&ev_buf[..n])
                    && let Some(action) = state.handle_input(ev)
                {
                    match action {
                        WatchAction::PlayHaptic { pattern, strength_pct } => {
                            if let Some(t) = send_pmic(pmic_ch, PmicRequest::PlayHaptic { pattern, strength_pct }) {
                                state.update_telemetry(t);
                            }
                        }
                        WatchAction::Reboot { bootloader } => {
                            let _ = send_pmic(pmic_ch, PmicRequest::Reboot { bootloader });
                        }
                        WatchAction::SetAudioCapture { active } => {
                            if let Some(a) = send_audio(audio_ch, AudioRequest::SetCapture { active }) {
                                state.update_audio(a);
                            }
                        }
                        WatchAction::SetAudioListen { armed } => {
                            if let Some(a) = send_audio(audio_ch, AudioRequest::SetListen { armed }) {
                                state.update_audio(a);
                            }
                        }
                        WatchAction::ResetAudioWake => {
                            if let Some(a) = send_audio(audio_ch, AudioRequest::ResetWakeCount) {
                                state.update_audio(a);
                            }
                        }
                        WatchAction::PlayChime => {
                            if let Some(a) = send_audio(audio_ch, AudioRequest::PlayChime) {
                                state.update_audio(a);
                            }
                        }
                        WatchAction::SetBrightness { pct } => {
                            if let Some(dsi) = dsi0.as_mut() {
                                let ok = dsi_brightness::set_panel_brightness(dsi, dsi_brightness::pct_to_level(pct));
                                state.brightness_hw = ok;
                            }
                        }
                    }
                }
            }
        }

        let now = sys::clock();
        let dt_ms = now.saturating_sub(last_ns) / 1_000_000;
        if dt_ms > 0 {
            last_ns = now;
            state.tick_ms(dt_ms);
        }

        if now >= next_telemetry_ns {
            next_telemetry_ns = now.saturating_add(TELEMETRY_NS);
            if let Some(t) = send_pmic(pmic_ch, PmicRequest::GetTelemetry) {
                state.update_telemetry(t);
            }
        }
        if now >= next_audio_ns {
            let period = if state.screen == Screen::Mic { AUDIO_FAST_NS } else { AUDIO_IDLE_NS };
            next_audio_ns = now.saturating_add(period);
            if let Some(a) = send_audio(audio_ch, AudioRequest::GetStatus) {
                state.update_audio(a);
            }
        }

        state.render(&mut surface);
        fb.blit_centered(&surface);

        let _ = sys::notify_wait(wake, now.saturating_add(FRAME_NS));
    }
}
