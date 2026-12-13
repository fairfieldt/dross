// SPDX-License-Identifier: GPL-2.0-only
//! `hoki-inputd`: restartable Dross userspace input driver for Fossil Gen 6 (`hoki`).
//!
//! Combines:
//! - TLMM active-low top pusher (GPIO 35, `STEM_1`) and auxiliary GPIOs (74, 126)
//! - PM660 PON middle crown push (`KPDPWR`, bit 0) and bottom pusher (`RESIN`, bit 1) via `hoki-pmicd`
//! - Raydium UB128BLX01 / WT030 PDA2 touchscreen (`0x39`) on `i2c@78b8000` (BLSP1 QUP4, `hoki-i2c4`),
//!   with TLMM pad configuration (`gpio14`/`gpio15` -> `blsp_i2c4`), hardware reset (`gpio64`), and IRQ (`gpio65`)
//!
//! Emits unified `InputEvent` messages to `oscar-watch` over the `input` channel.
//! Gracefully stays quiet when hardware MMIO grants are absent (QEMU mode) and quiesces I2C on stop.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{
    Handle,
    abi::{io, vm},
    bootstrap::Bootstrap,
    deadline::Duration,
    println,
    service::Service,
    sys, thread,
};
use hoki_hw::{
    buttons::{ButtonTracker, TLMM_IN_OUT_OFFSET, tlmm_active_low_pressed},
    pm660::{PON_KPDPWR_BIT, PON_RESIN_BIT},
    protocol::{InputEvent, PMIC_REPLY_BYTES, PmicRequest, PmicTelemetry},
    qup_i2c::{QupI2c, QupRegs},
    raydium::{self, MAX_TOUCH_POINTS, POINT_BYTES, RAYDIUM_I2C_ADDR, StatusPacket},
};

dross_rt::main!(main);

const STOP_BIT: u64 = 1;
const POLL_INTERVAL_NS: u64 = 16_000_000; // ~60 Hz input polling

// TLMM per-pin register offsets and CTL values (from pinctrl-sdm429w.c)
const TLMM_CTL_OFFSET: u64 = 0x00;
const TLMM_I2C4_ACTIVE_CTL: u32 = (3 << 2) | 3; // func=3 (blsp_i2c4), pull=PULL_UP, drv=2mA
const TLMM_GPIO_IN_PU_CTL: u32 = 3; // func=0 (gpio), OE=0, pull=PULL_UP
const TLMM_GPIO_OUT_PU_CTL: u32 = (1 << 9) | 3; // func=0 (gpio), OE=1, pull=PULL_UP
const TLMM_OUT_HIGH: u32 = 1 << 1;

struct MappedQup {
    base: u64,
}

impl QupRegs for MappedQup {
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

    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

fn map_resource(boot: &Bootstrap, name: &str) -> Option<u64> {
    let res = boot.handle(&alloc::format!("resource/{name}"))?;
    let base = boot.value_u64(&alloc::format!("{name}-base"))?;
    let size = boot.value_u64(&alloc::format!("{name}-size"))?;
    let mem = sys::mem_physical(res, base, size).ok()?;
    let va = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE).ok()?;
    let _ = sys::close(mem);
    Some(va)
}

fn configure_touch_pads_and_reset(boot: &Bootstrap) {
    // Configure I2C4 SDA (GPIO 14) & SCL (GPIO 15) for blsp_i2c4 active state.
    for pin in ["hoki-gpio14", "hoki-gpio15"] {
        if let Some(va) = map_resource(boot, pin) {
            io::write32(va + TLMM_CTL_OFFSET, TLMM_I2C4_ACTIVE_CTL);
            io::device_fence();
        }
    }
    // Configure touch IRQ (GPIO 65) as active-low input with pull-up.
    if let Some(va) = map_resource(boot, "hoki-gpio65") {
        io::write32(va + TLMM_CTL_OFFSET, TLMM_GPIO_IN_PU_CTL);
        io::device_fence();
    }
    // Hardware-reset Raydium (GPIO 64: drive low 10 ms, release high, wait 360 ms per stock DTBO).
    if let Some(va) = map_resource(boot, "hoki-gpio64") {
        io::write32(va + TLMM_CTL_OFFSET, TLMM_GPIO_OUT_PU_CTL);
        io::write32(va + TLMM_IN_OUT_OFFSET, 0);
        io::device_fence();
        thread::sleep(Duration::from_millis(10));
        io::write32(va + TLMM_IN_OUT_OFFSET, TLMM_OUT_HIGH);
        io::device_fence();
        thread::sleep(Duration::from_millis(360));
    }
}

fn probe_raydium_i2c4(boot: &Bootstrap) -> Option<(QupI2c<MappedQup>, u8)> {
    let va = map_resource(boot, "hoki-i2c4")?;
    configure_touch_pads_and_reset(boot);
    // Start in 100 kHz standard mode for maximum signal reliability on bring-up.
    let mut qup = QupI2c::new(MappedQup { base: va }, 19_200_000, 100_000);
    let init_st = qup.bus_status();
    println!("hoki-inputd: i2c4 initial QUP_I2C_STATUS={init_st:#x}");
    for attempt in 0..3 {
        match qup.write(RAYDIUM_I2C_ADDR, &[raydium::REG_PAGE_SELECT, raydium::PAGE_0]) {
            Ok(()) => {
                let mut st = [0u8; 4];
                match qup.write_read(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_STATUS], &mut st) {
                    Ok(()) => {
                        let mut fw = [0u8; 4];
                        let _ = qup.write_read(RAYDIUM_I2C_ADDR, &[raydium::REG_FW_VERSION], &mut fw);
                        println!(
                            "hoki-inputd: Raydium UB128BLX01 detected on hoki-i2c4 (0x39), status={st:02x?}, fw={fw:02x?}"
                        );
                        return Some((qup, 4));
                    }
                    Err(e) => println!("hoki-inputd: Raydium status read attempt {} failed: {e:?}", attempt + 1),
                }
            }
            Err(e) => println!("hoki-inputd: Raydium page0 write attempt {} failed: {e:?}", attempt + 1),
        }
        thread::sleep(Duration::from_millis(120));
    }
    qup.quiesce();
    None
}

fn poll_pon_keys(pmic_ch: Option<Handle>) -> u8 {
    let Some(ch) = pmic_ch else { return 0 };
    let req = PmicRequest::GetTelemetry.encode();
    if sys::channel_write(ch, &req, &[]).is_err() {
        return 0;
    }
    let mut buf = [0u8; PMIC_REPLY_BYTES];
    if let Ok((n, _)) = sys::channel_read(ch, &mut buf, &mut [], sys::after_ms(10))
        && let Some(t) = PmicTelemetry::decode(&buf[..n])
    {
        return t.pon_keys;
    }
    0
}

fn emit(out: Option<Handle>, ev: InputEvent) {
    if let Some(ch) = out {
        let _ = sys::channel_write(ch, &ev.encode(), &[]);
    }
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-inputd: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    let out = boot.handle("input");
    let pmic_ch = boot.handle("pmic-input");

    let gpio_top = map_resource(&boot, "hoki-gpio35");
    let gpio_fn1 = map_resource(&boot, "hoki-gpio74");
    let gpio_bot = map_resource(&boot, "hoki-gpio126");
    let gpio_ts_int = map_resource(&boot, "hoki-gpio65");
    let gpio_hw = gpio_top.is_some() || gpio_fn1.is_some() || gpio_bot.is_some();

    let mut touch = if boot.value_u64("probe-i2c").unwrap_or(0) != 0 {
        probe_raydium_i2c4(&boot)
    } else {
        None
    };
    let touch_bus = touch.as_ref().map_or(0, |(_, b)| *b);
    println!(
        "hoki-inputd: run {} (gpio_hw={gpio_hw}, touch_hw={}, bus=i2c{touch_bus})",
        service.start(),
        touch.is_some()
    );
    emit(out, InputEvent::Status { gpio_hw, touch_hw: touch.is_some(), touch_bus });

    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }

    let mut buttons = ButtonTracker::new();
    let mut last_pon = 0u8;
    let mut last_seq = 0u8;
    let mut active_slots = [false; MAX_TOUCH_POINTS];
    let mut tick: u32 = 0;

    loop {
        if service.stop_requested() {
            if let Some((ref mut qup, _)) = touch {
                qup.quiesce();
            }
            println!("hoki-inputd: stopped cleanly");
            return 0;
        }

        if gpio_hw || pmic_ch.is_some() {
            let read_btn = |va: Option<u64>| -> bool {
                va.is_some_and(|p| {
                    io::device_fence();
                    tlmm_active_low_pressed(io::read32(p + TLMM_IN_OUT_OFFSET))
                })
            };
            if tick % 2 == 0 {
                last_pon = poll_pon_keys(pmic_ch);
            }
            let top = read_btn(gpio_top);
            let crown = (last_pon & PON_KPDPWR_BIT) != 0;
            // Bottom pusher is PM660 PON RESIN on Fossil Gen 6 (plus GPIO 126 fallback).
            let bottom = (last_pon & PON_RESIN_BIT) != 0 || read_btn(gpio_bot);
            let fn1 = read_btn(gpio_fn1);
            buttons.poll([top, crown, bottom, fn1], |ev| {
                emit(out, ev);
            });
        }

        if let Some((ref mut qup, _)) = touch {
            let irq_low = gpio_ts_int.is_none_or(|p| {
                io::device_fence();
                tlmm_active_low_pressed(io::read32(p + TLMM_IN_OUT_OFFSET))
            });
            if irq_low || active_slots.iter().any(|&a| a) || (tick % 8 == 0) {
                let mut raw_st = [0u8; 4];
                if qup.write(RAYDIUM_I2C_ADDR, &[raydium::REG_PAGE_SELECT, raydium::PAGE_0]).is_ok()
                    && qup.write_read(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_STATUS], &mut raw_st).is_ok()
                    && let Some(st) = StatusPacket::decode(raw_st)
                {
                    if st.seq == 0 {
                        // IC report buffer is idle/cleared; allow the next non-zero seq even if it reuses 1.
                        last_seq = 0;
                    } else if st.seq != last_seq {
                        last_seq = st.seq;
                        if st.palm {
                            emit(out, InputEvent::Palm);
                        }
                        let mut next_slots = [false; MAX_TOUCH_POINTS];
                        if st.count > 0 {
                            let mut rpt = [0u8; MAX_TOUCH_POINTS * POINT_BYTES];
                            let need = (st.count as usize) * POINT_BYTES;
                            if qup.write_read(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_DATA], &mut rpt[..need]).is_ok() {
                                let (pts, n) = raydium::decode_points(&rpt[..need], st.count);
                                for pt in pts.into_iter().take(n).flatten() {
                                    let slot = (pt.id as usize).min(MAX_TOUCH_POINTS - 1);
                                    next_slots[slot] = true;
                                    if active_slots[slot] {
                                        emit(out, InputEvent::TouchMove { slot: slot as u8, x: pt.x, y: pt.y, pressure: pt.pressure });
                                    } else {
                                        emit(out, InputEvent::TouchDown { slot: slot as u8, x: pt.x, y: pt.y, pressure: pt.pressure });
                                    }
                                }
                            }
                        }
                        for slot in 0..MAX_TOUCH_POINTS {
                            if active_slots[slot] && !next_slots[slot] {
                                emit(out, InputEvent::TouchUp { slot: slot as u8 });
                            }
                        }
                        active_slots = next_slots;
                        let _ = qup.write(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_STATUS, 0x00]);
                    }
                }
            }
        }

        tick = tick.wrapping_add(1);
        let _ = sys::notify_wait(wake, sys::clock().saturating_add(POLL_INTERVAL_NS));
    }
}
