// SPDX-License-Identifier: GPL-2.0-only
//! `hoki-inputd`: restartable Dross userspace input driver for Fossil Gen 6 (`hoki`).
//!
//! Combines:
//! - TLMM active-low physical side pushers (Top GPIO 35, Fn1 GPIO 74, Bottom GPIO 126)
//! - PM660 PON middle crown press (`KPDPWR`), queried from `hoki-pmicd`
//! - Raydium WT030 / U128BLA03 PDA2 touchscreen (`0x39`) over BLSP QUPv2 I2C (probing `hoki-i2c2` first,
//!   then other delegated buses if needed)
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
    println,
    service::Service,
    sys,
};
use hoki_hw::{
    buttons::{ButtonTracker, TLMM_IN_OUT_OFFSET, tlmm_active_low_pressed},
    pm660::PON_KPDPWR_BIT,
    protocol::{InputEvent, PMIC_REPLY_BYTES, PmicRequest, PmicTelemetry},
    qup_i2c::{QupI2c, QupRegs},
    raydium::{self, MAX_TOUCH_POINTS, POINT_BYTES, RAYDIUM_I2C_ADDR, StatusPacket},
};

dross_rt::main!(main);

const STOP_BIT: u64 = 1;
const POLL_INTERVAL_NS: u64 = 16_000_000; // ~60 Hz input polling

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

fn probe_raydium(boot: &Bootstrap) -> Option<(QupI2c<MappedQup>, u8)> {
    // Check i2c2 (0x78b6000, status="okay" in sda429-hoki.dts) first, then remaining buses.
    const ORDER: [(u8, &str); 8] = [
        (2, "hoki-i2c2"),
        (1, "hoki-i2c1"),
        (3, "hoki-i2c3"),
        (4, "hoki-i2c4"),
        (6, "hoki-i2c6"),
        (7, "hoki-i2c7"),
        (8, "hoki-i2c8"),
        (5, "hoki-i2c5"),
    ];
    for &(bus_idx, name) in &ORDER {
        let Some(va) = map_resource(boot, name) else { continue };
        let mut qup = QupI2c::new(MappedQup { base: va }, 19_200_000, 400_000);
        if qup.write(RAYDIUM_I2C_ADDR, &[raydium::REG_PAGE_SELECT, raydium::PAGE_0]).is_ok() {
            let mut st = [0u8; 4];
            if qup.write_read(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_STATUS], &mut st).is_ok() {
                println!(
                    "hoki-inputd: Raydium WT030 detected on {name} (0x39), status={st:02x?}"
                );
                return Some((qup, bus_idx));
            }
        }
        qup.quiesce();
    }
    None
}

fn poll_pon_crown(pmic_ch: Option<Handle>) -> bool {
    let Some(ch) = pmic_ch else { return false };
    let req = PmicRequest::GetTelemetry.encode();
    if sys::channel_write(ch, &req, &[]).is_err() {
        return false;
    }
    let mut buf = [0u8; PMIC_REPLY_BYTES];
    if let Ok((n, _)) = sys::channel_read(ch, &mut buf, &mut [], sys::after_ms(10))
        && let Some(t) = PmicTelemetry::decode(&buf[..n])
    {
        return (t.pon_keys & PON_KPDPWR_BIT) != 0;
    }
    false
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
        probe_raydium(&boot)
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
    let mut last_crown = false;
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
                last_crown = poll_pon_crown(pmic_ch);
            }
            buttons.poll([read_btn(gpio_top), last_crown, read_btn(gpio_bot), read_btn(gpio_fn1)], |ev| {
                emit(out, ev);
            });
        }

        if let Some((ref mut qup, _)) = touch {
            // Poll whenever ts_int (active-low GPIO 65) is asserted or periodically to catch releases.
            let irq_low = gpio_ts_int.is_none_or(|p| {
                io::device_fence();
                tlmm_active_low_pressed(io::read32(p + TLMM_IN_OUT_OFFSET))
            });
            if irq_low || active_slots.iter().any(|&a| a) || (tick % 8 == 0) {
                let mut raw_st = [0u8; 4];
                if qup.write(RAYDIUM_I2C_ADDR, &[raydium::REG_PAGE_SELECT, raydium::PAGE_0]).is_ok()
                    && qup.write_read(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_STATUS], &mut raw_st).is_ok()
                    && let Some(st) = StatusPacket::decode(raw_st)
                    && st.seq != last_seq
                {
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
                    // Acknowledge report so Raydium prepares the next one.
                    let _ = qup.write(RAYDIUM_I2C_ADDR, &[raydium::REG_TCH_RPT_STATUS, 0x00]);
                }
            }
        }

        tick = tick.wrapping_add(1);
        let _ = sys::notify_wait(wake, sys::clock().saturating_add(POLL_INTERVAL_NS));
    }
}
