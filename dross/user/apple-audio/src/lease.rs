// SPDX-License-Identifier: GPL-2.0-only
//! Protected speaker lease, muted. With AP88 low, start NCO1/MCA1 playback of
//! zeros (ADMAC 4) and the MCA2 sense FE. In the kernel's AP88 window, set up
//! the four amplifiers in mute, start sense capture (ADMAC 11) and renew the
//! lease once per contiguous 4096-frame capture with four gain readbacks.
//! Then stop renewing and watch the kernel cut AP88. Sense samples stay in the
//! DMA ring; only per-channel mean/RMS/peak are logged.
use super::*;
use crate::{
    codec,
    speaker::{self as sp, admac as ad, sense},
};
use dross_abi::audio_cutoff as op;

/// Two renewals with the amplifiers muted, then three in active mode with
/// the digital volume at mute, then a planned stop.
const RENEWALS: u64 = 5;
const MUTED_PERIODS: u64 = 2;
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
/// 4096 frames at 48 kHz on the 24 MHz report counter.
const PERIOD_TICKS: u64 = 4096 * 500;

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
fn spin(ns: u64) {
    let until = sys::clock() + ns;
    while sys::clock() < until {
        core::hint::spin_loop();
    }
}
const AMPS: [(usize, u8); 4] = [(0, 0x38), (0, 0x39), (1, 0x3b), (1, 0x3c)];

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

impl Owner {
    pub fn speaker_lease(&mut self, cutoff_descriptor: Handle, playback_descriptor: Handle) {
        let say = |s: &str| dross_rt::println!("audio-lease: {s}");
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
            Err(e) => return dross_rt::println!("audio-lease: CLAIM {e:?}"),
        };
        let shutdown_pin = self.pinctrl_view + 4 * pins::SHUTDOWN_PIN as u64;
        if r(shutdown_pin, 0) & 1 != 0 {
            return say("AP88 not low");
        }
        // DMA before ADMAC power: translation is installed while sio_adma is off.
        let mut space = match dross_rt::pci::DmaSpace::platform(dma, group, 16384) {
            Ok(s) => s,
            Err(e) => return dross_rt::println!("audio-lease: DART {e:?}"),
        };
        let tx_bytes = (sp::PERIOD_BYTES * sp::PERIODS as u64) as usize;
        let rx_bytes = (sense::PERIOD_BYTES * sense::PERIODS as u64) as usize;
        let (Ok(tx), Ok(rx)) = (
            space.alloc_with(tx_bytes, dross_abi::dma::READ),
            space.alloc_with(rx_bytes, dross_abi::dma::WRITE),
        ) else {
            return say("DMA buffers failed");
        };
        unsafe {
            core::ptr::write_bytes(tx.ptr as *mut u8, 0, tx_bytes);
            core::slice::from_raw_parts_mut(rx.ptr as *mut i16, rx_bytes / 2).fill(FILL);
        }
        civac(tx.ptr, tx_bytes as u64);
        civac(rx.ptr, rx_bytes as u64);
        // Power, clocks and controllers while AP88 is low.
        if let Err(e) = self.power.ensure_on(apple_pmgr::Domain::AudioDma, sys::after_ms(500)) {
            return dross_rt::println!("audio-lease: AudioDma {e:?}");
        }
        let n = nco + sp::NCO_STRIDE * sp::FE as u64;
        let Ok(image) = crate::nco::Image::for_j413_rate(sp::BCLK_HZ) else { return say("NCO rate") };
        for (i, v) in image.words().into_iter().enumerate() {
            w(n, 4 + 4 * i as u64, v);
        }
        m(n, 0, 1 << 31, 1 << 31);
        for d in [apple_pmgr::Domain::Mca1, apple_pmgr::Domain::Mca2, apple_pmgr::Domain::I2c1, apple_pmgr::Domain::I2c3] {
            if let Err(e) = self.power.ensure_on(d, sys::after_ms(500)) {
                return dross_rt::println!("audio-lease: {d:?} {e:?}");
            }
        }
        for c in &mut self.controllers {
            if let Err(e) = c.inspect() {
                return dross_rt::println!("audio-lease: I2C inspect {e:?}");
            }
        }
        // MCA: BE ports, speaker FE1 (TX, clock provider), sense FE2 (RXB, consumer).
        for be in sp::BE {
            let c = mca + sp::cluster(be);
            w(c, sp::PORT_DATA_SEL, sp::PORT_DATA);
            w(c, sp::PORT_CLOCK_SEL, sp::PORT_CLOCK);
            m(c, sp::PORT_ENABLES, sp::PORT_ENABLE_BITS, sp::PORT_ENABLE_BITS);
        }
        let fe = mca + sp::cluster(sp::FE);
        let tx_unit = fe + sp::TXA;
        w(tx_unit, sp::TX_BITSTART, 1);
        let (mask, conf) = sp::tx_serdes_conf();
        m(tx_unit, sp::TX_SERDES_CONF, mask, conf);
        for (i, v) in sp::tx_slot_masks().into_iter().enumerate() {
            w(tx_unit, sp::TX_SERDES_SLOTMASK + 4 * i as u64, v);
        }
        w(switch, sp::DMA_ADAPTER.0, sp::DMA_ADAPTER.1);
        for (off, v) in &sp::FE_CLOCK[1..] {
            w(fe, *off, *v);
        }
        w(fe, sp::FE_CLOCK[0].0, sp::FE_CLOCK[0].1);
        m(fe, sp::SYNCGEN_STATUS, 1, 1);
        m(fe, sp::STATUS, 1, 1);
        let sfe = mca + sp::cluster(sense::FE);
        let rx_unit = sfe + sense::RXB;
        w(rx_unit, sense::RX_BITSTART, 1);
        let (mask, conf) = sense::rx_serdes_conf();
        m(rx_unit, sense::RX_SERDES_CONF, mask, conf);
        w(rx_unit, sense::RX_SLOTMASK, sense::RX_SLOT_MASKS[0]);
        w(rx_unit, sense::RX_SLOTMASK + 4, sense::RX_SLOT_MASKS[1]);
        w(rx_unit, sense::RX_SERDES_PORT, sense::PORTMASK);
        w(switch, sense::DMA_ADAPTER.0, sense::DMA_ADAPTER.1);
        w(sfe, sp::SYNCGEN_MCLK_SEL, sense::MCLK_SEL);
        m(sfe, sp::SYNCGEN_STATUS, 1, 1);
        // ADMAC: zeros out on 4, sense in on 11.
        w(admac, ad::TX_STOP, ad::start_bit(sp::CHANNEL));
        w(admac, ad::RX_STOP, ad::start_bit(sense::CHANNEL));
        let mut out = Ring::new(admac, sp::CHANNEL, tx.iova, sp::PERIOD_BYTES);
        let mut inp = Ring::new(admac, sense::CHANNEL, rx.iova, sense::PERIOD_BYTES);
        out.configure(ad::CARVEOUT_VALUE, ad::BUS_WIDTH_VALUE, ad::FIFOCTL_VALUE);
        inp.configure(ad::CARVEOUT_VALUE, sense::BUS_WIDTH_VALUE, sense::FIFOCTL_VALUE);
        out.submit(4);
        inp.submit(4);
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
        while let Ok(Some(_)) = out.take() {
            tx_reports += 1;
            out.submit(1);
        }
        dross_rt::println!(
            "audio-lease: clocks and zeros running with AP88 low: tx_reports={tx_reports} conf={:#x}/{:#x}",
            r(tx_unit, sp::TX_SERDES_CONF),
            r(rx_unit, sense::RX_SERDES_CONF)
        );
        let feed = |out: &mut Ring| -> bool {
            loop {
                match out.take() {
                    Ok(Some(_)) => out.submit(1),
                    Ok(None) => return true,
                    Err(e) => {
                        dross_rt::println!("audio-lease: TX ring error {e:#x}");
                        return false;
                    }
                }
            }
        };
        // The kernel window.
        let deadline = match sys::audio_cutoff_begin(cutoff, epoch) {
            Ok(d) => d,
            Err(e) => return dross_rt::println!("audio-lease: BEGIN {e:?}"),
        };
        let high = sys::clock();
        dross_rt::println!("audio-lease: window deadline=+{}ns", deadline - high);
        sleep(2);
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
        for &(bus, address) in &AMPS {
            if !ready {
                break;
            }
            let mut delay = |ms: u64| sleep(ms);
            let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) = (&mut self.controllers[bus], &mut delay);
            let id = crate::probe::codec(a.0, address).map(|c| c.revision_and_pg);
            let init = codec::muted_init(&mut a, address).map(|r| r.power_control);
            let tdm = codec::tdm_config(&mut a, address);
            let muted = codec::mute(&mut a, address);
            dross_rt::println!(
                "audio-lease: +{}ns amp {address:#04x} id={id:x?} init={init:x?} tdm={tdm:x?} mute={muted:x?}",
                sys::clock() - high
            );
            ready &= id.is_ok() && init.is_ok() && tdm.is_ok() && muted.is_ok();
            ready &= feed(&mut out);
        }
        if !ready {
            say("amplifier setup failed; no renewal, kernel cut follows");
        }
        // Sense capture: anchor = just before RX_START.
        early(rx_unit, sense::RX_SERDES_CONF, sense::FE + 1);
        let anchor = sys::clock();
        w(admac, ad::RX_START, ad::start_bit(sense::CHANNEL));
        m(rx_unit, sp::SERDES_STATUS, sp::SERDES_EN | sp::SERDES_RST, sp::SERDES_EN);
        dross_rt::println!("audio-lease: sense started +{}ns", anchor - high);
        let mut k = 0u64;
        let mut last_counter = 0u64;
        let mut last_deadline = deadline;
        let mut renewing = ready;
        let watch_until = |d: u64| d + 60_000_000;
        loop {
            let now = sys::clock();
            if r(shutdown_pin, 0) & 1 == 0 {
                dross_rt::println!(
                    "audio-lease: AP88 low at {}ns after the last deadline; periods={k}",
                    now as i64 - last_deadline as i64
                );
                break;
            }
            if now > watch_until(last_deadline) {
                say("CUTOFF FAIL: AP88 still high 60 ms after the deadline; REVOKE");
                let _ = sys::audio_cutoff_revoke(cutoff, epoch);
                break;
            }
            if !feed(&mut out) {
                renewing = false;
            }
            match inp.take() {
                Err(e) => {
                    dross_rt::println!("audio-lease: sense ring error {e:#x}; no renewal");
                    renewing = false;
                }
                Ok(None) => {}
                Ok(Some(words)) => {
                    let counter = words[0] as u64 | (words[1] as u64) << 32;
                    let continuous = k == 0 || counter.abs_diff(last_counter).abs_diff(PERIOD_TICKS) < 4_000;
                    last_counter = counter;
                    let slot = (k % sense::PERIODS as u64) * sense::PERIOD_BYTES;
                    civac(rx.ptr + slot, sense::PERIOD_BYTES);
                    let samples = unsafe {
                        core::slice::from_raw_parts(
                            (rx.ptr + slot) as *const i16,
                            (sense::PERIOD_BYTES / 2) as usize,
                        )
                    };
                    let stats = sense::stats(samples);
                    let untouched = samples.iter().filter(|&&v| v == FILL).count();
                    // Refill so a later stale period is recognised, then clean it out.
                    unsafe { core::slice::from_raw_parts_mut((rx.ptr + slot) as *mut i16, samples.len()).fill(FILL) };
                    civac(rx.ptr + slot, sense::PERIOD_BYTES);
                    let mut gain_mask = 0u64;
                    let mut gain_values = [(0u8, 0u8); 4];
                    let mut fault_values = [codec::Latches::default(); 4];
                    for (i, &(bus, address)) in AMPS.iter().enumerate() {
                        let mut delay = |ms: u64| sleep(ms);
                        let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                            (&mut self.controllers[bus], &mut delay);
                        if let Ok(g) = codec::gains(&mut a, address) {
                            gain_mask |= 1 << i;
                            gain_values[i] = g;
                        }
                        match codec::latches(&mut a, address) {
                            Ok(f) => fault_values[i] = f,
                            Err(_) => gain_mask &= !(1 << i),
                        }
                    }
                    let observed = sys::clock();
                    let (started, completed) = sense::capture(anchor, k);
                    k += 1;
                    inp.submit(1);
                    let active = k > MUTED_PERIODS;
                    let sensed = stats.as_ref().is_some_and(|s| !active || live(s));
                    let volume_muted = gain_values.iter().all(|&(dvc, _)| !active || dvc == codec::DVC_MUTE);
                    let ok = renewing && continuous && sensed && volume_muted && gain_mask == 15 && k <= RENEWALS;
                    dross_rt::println!(
                        "audio-lease: period {k} active={active} continuous={continuous} untouched={untouched} gains={gain_values:x?} latches={:x?} mask={gain_mask:#x} sense={stats:?} margin={}ns",
                        last_deadline as i64 - observed as i64
                    );
                    if renewing && k <= RENEWALS && !(sensed && volume_muted) {
                        say("sense not live or volume not at mute: no renewal, kernel cut follows");
                        renewing = false;
                    }
                    if ok {
                        let f = op::Feedback {
                            sequence: k,
                            command_serial: k,
                            started_ns: started,
                            completed_ns: completed,
                            gains_observed_ns: observed,
                            gain_mask,
                        };
                        match sys::audio_cutoff_renew(cutoff, epoch, &f) {
                            Ok(d) => {
                                dross_rt::println!("audio-lease: renewed {k} deadline=+{}ns", d - observed);
                                last_deadline = d;
                                if k == MUTED_PERIODS {
                                    for &(bus, address) in &AMPS {
                                        let mut delay = |ms: u64| sleep(ms);
                                        let mut a: (&mut i2c::Controller<DeviceRegisters>, &mut dyn FnMut(u64)) =
                                            (&mut self.controllers[bus], &mut delay);
                                        let mode = codec::activate_digitally_muted(&mut a, address);
                                        dross_rt::println!("audio-lease: amp {address:#04x} active, volume at mute: {mode:x?}");
                                        if mode.is_err() {
                                            renewing = false;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                dross_rt::println!("audio-lease: RENEW {k} refused {e:?}");
                                renewing = false;
                            }
                        }
                    } else if renewing && k > RENEWALS {
                        say("planned stop: no further renewal");
                        renewing = false;
                    }
                }
            }
            spin(200_000);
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
        m(rx_unit, sp::SERDES_STATUS, sp::SERDES_EN, 0);
        w(admac, ad::RX_STOP, ad::start_bit(sense::CHANNEL));
        m(tx_unit, sp::SERDES_STATUS, sp::SERDES_EN, 0);
        w(admac, ad::TX_STOP, ad::start_bit(sp::CHANNEL));
        say("transport stopped; buffers and domain retained");
        let _retained = (space, tx, rx);
        loop {
            sleep(1000)
        }
    }
}
