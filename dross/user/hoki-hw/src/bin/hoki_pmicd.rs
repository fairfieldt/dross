// SPDX-License-Identifier: GPL-2.0-only
//! `hoki-pmicd`: restartable Dross userspace PM660 service for Fossil Gen 6 (`hoki`).
//!
//! Owns the SDM429W SPMI PMIC Arbiter v2/v3 MMIO grants (`hoki-spmi-core`, `chnls`, `obsrvr`, `cnfg`)
//! when running on real hardware, and falls back gracefully to simulated telemetry when running in QEMU
//! so the full Oscar watch stack runs identically on both hardware and VM.
//!
//! Quiesces the PM660 ERM haptic motor on startup and on every `Service` stop request.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{
    Error, FOREVER, Handle,
    abi::{io, restart, vm},
    bootstrap::Bootstrap,
    deadline::Duration,
    println,
    service::Service,
    sys, thread,
};
use hoki_hw::{
    pm660,
    protocol::{PMIC_REQ_BYTES, PmicRequest, PmicTelemetry},
    spmi_v2::{Region, SpmiArbiter, SpmiRegs},
};

dross_rt::main!(main);

const STOP_BIT: u64 = 1;
const CLIENT_BIT: u64 = 2;
const INPUT_BIT: u64 = 4;

struct MappedSpmi {
    core: u64,
    chnls: u64,
    obsrvr: u64,
    cnfg: u64,
}

impl MappedSpmi {
    fn from_boot(boot: &Bootstrap) -> Option<Self> {
        let map = |name: &str| -> Option<u64> {
            let res = boot.handle(&alloc::format!("resource/{name}"))?;
            let base = boot.value_u64(&alloc::format!("{name}-base"))?;
            let size = boot.value_u64(&alloc::format!("{name}-size"))?;
            let mem = sys::mem_physical(res, base, size).ok()?;
            let va = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE).ok()?;
            let _ = sys::close(mem);
            Some(va)
        };
        Some(Self {
            core: map("hoki-spmi-core")?,
            chnls: map("hoki-spmi-chnls")?,
            obsrvr: map("hoki-spmi-obsrvr")?,
            cnfg: map("hoki-spmi-cnfg")?,
        })
    }

    fn addr(&self, region: Region, offset: u64) -> u64 {
        match region {
            Region::Core => self.core + offset,
            Region::Chnls => self.chnls + offset,
            Region::Obsrvr => self.obsrvr + offset,
            Region::Cnfg => self.cnfg + offset,
        }
    }
}

impl SpmiRegs for MappedSpmi {
    fn read32(&mut self, region: Region, offset: u64) -> u32 {
        io::device_fence();
        let v = io::read32(self.addr(region, offset));
        io::device_fence();
        v
    }

    fn write32(&mut self, region: Region, offset: u64, value: u32) {
        io::write32(self.addr(region, offset), value);
        io::device_fence();
    }

    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

fn simulated_telemetry(start_ns: u64, haptics_count: u32) -> PmicTelemetry {
    let up_secs = sys::clock().saturating_sub(start_ns) / 1_000_000_000;
    // Reference epoch 2026-12-12 10:09:30 UTC + live monotonic uptime
    PmicTelemetry {
        rtc_epoch_secs: 1_797_070_170u64.saturating_add(up_secs),
        soc_pct: 86,
        hw_present: false,
        charging: true,
        pon_keys: 0,
        vbatt_mv: 4165,
        ibatt_ma: -145,
        temp_deci_c: 294,
        haptics_count,
        last_status: 0,
    }
}

fn handle_request(
    arb: &mut Option<SpmiArbiter<MappedSpmi>>,
    system: Option<Handle>,
    start_ns: u64,
    epoch_base: u64,
    rtc_initial: u64,
    haptics_count: &mut u32,
    req: PmicRequest,
) -> PmicTelemetry {
    let adjust_rtc = |mut t: PmicTelemetry| -> PmicTelemetry {
        // PM660 RTC on Fossil Gen 6 stores raw seconds since PMIC cold boot (not Unix epoch).
        // Anchor it to `boot-epoch` when raw RTC is before 2023-11-14 so the watch shows wall time.
        if t.rtc_epoch_secs < 1_700_000_000 && epoch_base >= 1_700_000_000 {
            let delta = t.rtc_epoch_secs.saturating_sub(rtc_initial);
            t.rtc_epoch_secs = epoch_base.saturating_add(delta);
        }
        t
    };
    match req {
        PmicRequest::GetTelemetry => match arb {
            Some(a) => adjust_rtc(pm660::read_telemetry(a, *haptics_count)),
            None => simulated_telemetry(start_ns, *haptics_count),
        },
        PmicRequest::PlayHaptic { pattern, strength_pct } => {
            let mut status = 0u8;
            if let Some(a) = arb.as_mut() {
                if *haptics_count == 0 {
                    let st1 = a.read_u8(pm660::SID_PM660_1, pm660::HAP_STATUS_1).ok();
                    let cfg1 = a.read_u8(pm660::SID_PM660_1, pm660::HAP_CFG1).ok();
                    let vmax = a.read_u8(pm660::SID_PM660_1, pm660::HAP_VMAX_CFG).ok();
                    println!(
                        "hoki-pmicd: first haptic {pattern:?} str={strength_pct}% pre(st1={st1:?} cfg1={cfg1:?} vmax={vmax:?})"
                    );
                }
                match pm660::haptics_play_with_status(a, pattern, strength_pct, |ms| {
                    thread::sleep(Duration::from_millis(ms as u64));
                }) {
                    Ok((st1, en, play)) => {
                        if *haptics_count == 0 {
                            println!(
                                "hoki-pmicd: first haptic mid(st1={st1:#04x} en={en:#04x} play={play:#04x})"
                            );
                        }
                    }
                    Err(e) => {
                        if *haptics_count < 3 {
                            println!("hoki-pmicd: haptics_play error: {e:?}");
                        }
                        status = 1;
                    }
                }
            }
            *haptics_count = haptics_count.saturating_add(1);
            let mut t = match arb {
                Some(a) => adjust_rtc(pm660::read_telemetry(a, *haptics_count)),
                None => simulated_telemetry(start_ns, *haptics_count),
            };
            t.last_status = status;
            t
        }
        PmicRequest::StopHaptic => {
            if let Some(a) = arb.as_mut() {
                let _ = pm660::haptics_stop(a);
            }
            match arb {
                Some(a) => adjust_rtc(pm660::read_telemetry(a, *haptics_count)),
                None => simulated_telemetry(start_ns, *haptics_count),
            }
        }
        PmicRequest::Reboot { bootloader } => {
            if let Some(a) = arb.as_mut() {
                let _ = pm660::haptics_stop(a);
            }
            if let Some(sys_h) = system {
                let reason = if bootloader { restart::BOOTLOADER } else { restart::NORMAL };
                println!("hoki-pmicd: reboot requested (bootloader={bootloader})");
                let _ = sys::system_reset(sys_h, reason);
            }
            let mut t = match arb {
                Some(a) => adjust_rtc(pm660::read_telemetry(a, *haptics_count)),
                None => simulated_telemetry(start_ns, *haptics_count),
            };
            t.last_status = 2;
            t
        }
    }
}

fn drain_channel(
    ch: Handle,
    arb: &mut Option<SpmiArbiter<MappedSpmi>>,
    system: Option<Handle>,
    start_ns: u64,
    epoch_base: u64,
    rtc_initial: u64,
    haptics_count: &mut u32,
) {
    let mut buf = [0u8; 64];
    let mut handles = [Handle(0); 4];
    while let Ok((n, nh)) = sys::channel_read(ch, &mut buf, &mut handles, 0) {
        for h in &handles[..nh] {
            let _ = sys::close(*h);
        }
        if n >= PMIC_REQ_BYTES
            && let Some(req) = PmicRequest::decode(&buf[..n])
        {
            let reply = handle_request(arb, system, start_ns, epoch_base, rtc_initial, haptics_count, req);
            let _ = sys::channel_write(ch, &reply.encode(), &[]);
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-pmicd: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    let start_ns = sys::clock();
    let epoch_base = boot.value_u64("boot-epoch").unwrap_or(0);
    let system = boot.handle("resource/system");
    let watch_ch = boot.handle("pmic");
    let input_ch = boot.handle("pmic-input");

    let mut arb = MappedSpmi::from_boot(&boot).map(|mapped| SpmiArbiter::init(mapped, 0));
    let mut rtc_initial = 0u64;
    if let Some(a) = arb.as_mut() {
        let _ = pm660::haptics_stop(a);
        let t = pm660::read_telemetry(a, 0);
        rtc_initial = t.rtc_epoch_secs;
        let bg_rst_st = pm660::pulse_bg_reset(a, |ms| {
            thread::sleep(Duration::from_millis(ms as u64));
        });
        let mut pon_r = [0u8; 8];
        let mut gen2_a = [0u8; 6];
        let mut gen2_b = [0u8; 6];
        let _ = a.read(0, 0x0808, &mut pon_r);
        let _ = a.read(0, 0x08c0, &mut gen2_a);
        let _ = a.read(0, 0x08c6, &mut gen2_b);
        let mut hap_r = [0u8; 10];
        for (i, reg) in [0xc00au16, 0xc046, 0xc048, 0xc04c, 0xc04d, 0xc04e, 0xc051, 0xc052, 0xc054, 0xc070].into_iter().enumerate() {
            hap_r[i] = a.read_u8(pm660::SID_PM660_1, reg).unwrap_or(0xff);
        }
        println!(
            "hoki-pmicd: run {} SPMI v2 rev {:#x} ({} APIDs) | RTC={} SOC={}% {}mV {}mA {}.{}C | bg_rst={bg_rst_st:02x?} | hap={hap_r:02x?} | pon={pon_r:02x?} g2a={gen2_a:02x?} g2b={gen2_b:02x?}",
            service.start(),
            a.version(),
            a.mapped_count(),
            t.rtc_epoch_secs,
            t.soc_pct,
            t.vbatt_mv,
            t.ibatt_ma,
            t.temp_deci_c / 10,
            (t.temp_deci_c % 10).abs()
        );
    } else {
        println!("hoki-pmicd: run {} (no SPMI grants; QEMU/simulated telemetry mode)", service.start());
    }

    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }
    if let Some(ch) = watch_ch {
        let _ = sys::channel_bind(ch, wake, CLIENT_BIT);
    }
    if let Some(ch) = input_ch {
        let _ = sys::channel_bind(ch, wake, INPUT_BIT);
    }

    let mut haptics_count = 0u32;
    loop {
        if service.stop_requested() {
            if let Some(a) = arb.as_mut() {
                let _ = pm660::haptics_stop(a);
            }
            println!("hoki-pmicd: stopped cleanly (haptics quiesced)");
            return 0;
        }
        if let Some(ch) = watch_ch {
            drain_channel(ch, &mut arb, system, start_ns, epoch_base, rtc_initial, &mut haptics_count);
        }
        if let Some(ch) = input_ch {
            drain_channel(ch, &mut arb, system, start_ns, epoch_base, rtc_initial, &mut haptics_count);
        }
        match sys::notify_wait(wake, FOREVER) {
            Ok(_) | Err(Error::TimedOut) => {}
            Err(_) => return 1,
        }
    }
}
