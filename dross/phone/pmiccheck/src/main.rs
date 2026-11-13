// SPDX-License-Identifier: GPL-2.0-only
//! Read-only PMIC and pin inventory for the buttons, slider, motor and LED. It makes only `PMIC` reads on the
//! kernel's `PmicRead` grants and reads four TLMM pin pages through read-only mappings. It writes nothing,
//! always exits 0 so the image reboots to Android, and prints short lines with the verdict last.
//! Registers and meanings: dross/phone/plans/buttons-vibration-led.md sections 4 and 11.
#![no_std]
#![no_main]
use core::fmt::Write;
use dross_rt::{Error, Handle, abi::{pmic, vm}, bootstrap::Bootstrap, sys};
dross_rt::main!(run);

fn line(args: core::fmt::Arguments<'_>) {
    struct Text {
        bytes: [u8; 160],
        len: usize,
    }
    impl Write for Text {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let n = s.floor_char_boundary(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut text = Text { bytes: [0; 160], len: 0 };
    let _ = text.write_fmt(args);
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("pmic: text"));
}
macro_rules! out { ($($a:tt)*) => { line(format_args!($($a)*)) }; }

struct Tally {
    ok: u32,
    err: u32,
}

fn grant(boot: &Bootstrap, name: &str) -> Option<Handle> {
    boot.handle(name)
}

/// One read of `n` bytes; a failure is counted and its kernel-recorded cause printed once.
fn read(h: Handle, t: &mut Tally, slave: u64, address: u64, n: u64, what: &str) -> Option<[u8; 8]> {
    match sys::pmic(h, pmic::READ, slave << 16 | address, n) {
        Ok(v) => {
            t.ok += 1;
            Some(v.to_le_bytes())
        }
        Err(e) => {
            t.err += 1;
            let last = sys::pmic(h, pmic::LAST_FAILURE_OP, 0, 0).unwrap_or(0);
            out!("ERR {what} {slave:x}:{address:04x}x{n} {e:?} k{} s{:x}", last >> 32, last as u32);
            None
        }
    }
}

/// Bytes as hex, `--` for a failed read.
fn show(b: &Option<[u8; 8]>, n: usize) -> Hex {
    Hex { b: *b, n }
}
struct Hex {
    b: Option<[u8; 8]>,
    n: usize,
}
impl core::fmt::Display for Hex {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for i in 0..self.n {
            match self.b {
                Some(b) => write!(f, "{}{:02x}", if i == 0 { "" } else { " " }, b[i])?,
                None => write!(f, "{}--", if i == 0 { "" } else { " " })?,
            }
        }
        Ok(())
    }
}

fn peripheral(h: Handle, ppid: u64, t: &mut Tally) {
    let mut n = 0;
    loop {
        match sys::pmic(h, pmic::PERIPHERAL, ppid, n) {
            Ok(v) => {
                t.ok += 1;
                out!("p{ppid:03x} apid {:3} wr {} irq {} use {} of {}", v & 0x3ff, (v >> 10) & 7, (v >> 13) & 1, (v >> 14) & 1, (v >> 16) & 0x3ff);
            }
            Err(Error::NotFound) if n > 0 => return,
            Err(e) => {
                t.err += 1;
                out!("ERR p{ppid:03x} n{n} {e:?}");
                return;
            }
        }
        n += 1;
        if n >= 8 {
            return;
        }
    }
}

fn pins(boot: &Bootstrap, t: &mut Tally) {
    // Active-low slider pins: 126 top (silent), 52 middle (vibrate), 24 bottom (ring); 124 is the hall sensor.
    let mut level = [None; 4];
    for (i, pin) in [24u64, 52, 124, 126].into_iter().enumerate() {
        let name = alloc_name(pin);
        let Some(h) = boot.handle(name.as_str()) else {
            t.err += 1;
            out!("ERR gpio{pin} no grant");
            continue;
        };
        let words = (|| -> Result<[u32; 4], Error> {
            let at = sys::vm_map(h, 0, 4096, 0, vm::READ)?;
            // SAFETY: a read-only device page mapped just above; four aligned word reads inside it.
            let w = unsafe { core::array::from_fn(|k| core::ptr::read_volatile((at as *const u32).add(k))) };
            sys::vm_unmap(at, 4096)?;
            Ok(w)
        })();
        match words {
            Ok(w) => {
                t.ok += 1;
                level[i] = Some(w[1] & 1);
                out!("g{pin:<3} ctl {:08x} io {:08x} cfg {:08x} st {:08x}", w[0], w[1], w[2], w[3]);
            }
            Err(e) => {
                t.err += 1;
                out!("ERR gpio{pin} map {e:?}");
            }
        }
    }
    let [b24, b52, h124, t126] = level;
    let position = match (t126, b52, b24) {
        (Some(0), Some(1), Some(1)) => "top silent",
        (Some(1), Some(0), Some(1)) => "middle vibrate",
        (Some(1), Some(1), Some(0)) => "bottom ring",
        (None, _, _) | (_, None, _) | (_, _, None) => "unread",
        _ => "not one pin low",
    };
    out!("slider 126={} 52={} 24={}: {position}", fmt1(t126), fmt1(b52), fmt1(b24));
    out!("hall 124={}", fmt1(h124));
}
fn fmt1(v: Option<u32>) -> char {
    match v {
        Some(0) => '0',
        Some(_) => '1',
        None => '-',
    }
}
/// `hardware/qcom-tlmm-gpioNN` without allocation.
struct Name {
    bytes: [u8; 32],
    len: usize,
}
impl Name {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}
fn alloc_name(pin: u64) -> Name {
    let mut n = Name { bytes: [0; 32], len: 0 };
    struct W<'a>(&'a mut Name);
    impl Write for W<'_> {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            self.0.bytes[self.0.len..self.0.len + s.len()].copy_from_slice(s.as_bytes());
            self.0.len += s.len();
            Ok(())
        }
    }
    let _ = write!(W(&mut n), "hardware/qcom-tlmm-gpio{pin}");
    n
}

fn run(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            out!("pmic-inv: bootstrap {e:?}");
            sys::log_written();
            return 0;
        }
    };
    let mut t = Tally { ok: 0, err: 0 };
    let (pon, keys, hap, lpg, tri) = (
        grant(&boot, "resource/qcom-pmic-pon-read"),
        grant(&boot, "resource/qcom-pmic-keys-read"),
        grant(&boot, "resource/qcom-pmic-haptics-read"),
        grant(&boot, "resource/qcom-pmic-lpg-read"),
        grant(&boot, "resource/qcom-pmic-triled-read"),
    );
    let (Some(pon), Some(keys), Some(hap), Some(lpg), Some(tri)) = (pon, keys, hap, lpg, tri) else {
        out!("pmic-inv: no PMIC grants (node or probe boot missing)");
        pins(&boot, &mut t);
        out!("pmic-inv: DONE ok {} err {} (no PMIC)", t.ok, t.err);
        sys::log_written();
        return 0;
    };
    match sys::pmic(pon, pmic::VERSION, 0, 0) {
        Ok(v) => out!("pmic-inv: arbiter {v:08x} {}", if v >= 0x5000_0000 { "v5" } else { "NOT v5" }),
        Err(e) => {
            out!("pmic-inv: arbiter version {e:?}");
            out!("pmic-inv: DONE ok 0 err 1");
            sys::log_written();
            return 0;
        }
    }
    for (h, ppid) in [(pon, 0x008), (keys, 0x0c4), (keys, 0x0c5), (lpg, 0x3b3), (lpg, 0x3b4), (lpg, 0x3b5), (hap, 0x3c0), (tri, 0x3d0)] {
        peripheral(h, ppid, &mut t);
    }
    // PON: type, subtype, real-time status, then the reset configuration and reason registers, read only.
    let b = read(pon, &mut t, 0, 0x0804, 2, "pon id");
    let r = read(pon, &mut t, 0, 0x0810, 1, "pon rt");
    out!("pon type/sub {} rt {}", show(&b, 2), show(&r, 1));
    let b = read(pon, &mut t, 0, 0x0840, 8, "pon 40");
    out!("pon 40-47 {}", show(&b, 8));
    let b = read(pon, &mut t, 0, 0x0848, 4, "pon 48");
    out!("pon 48-4b {}", show(&b, 4));
    let (a, b, c, d) = (
        read(pon, &mut t, 0, 0x085a, 2, "pon 5a"),
        read(pon, &mut t, 0, 0x0870, 2, "pon 70"),
        read(pon, &mut t, 0, 0x0874, 2, "pon 74"),
        read(pon, &mut t, 0, 0x088f, 1, "pon 8f"),
    );
    out!("pon 5a {} 70 {} 74 {} 8f {}", show(&a, 2), show(&b, 2), show(&c, 2), show(&d, 1));
    let mut reasons = [None; 6];
    for (i, off) in [0xc0u64, 0xc2, 0xc5, 0xc7, 0xc8, 0xca].into_iter().enumerate() {
        reasons[i] = read(pon, &mut t, 0, 0x0800 + off, 1, "pon reason");
    }
    out!("pon reasons c0 {} c2 {} c5 {} c7 {} c8 {} ca {}", show(&reasons[0], 1), show(&reasons[1], 1), show(&reasons[2], 1),
        show(&reasons[3], 1), show(&reasons[4], 1), show(&reasons[5], 1));
    // PMIC GPIO5 and 6: volume down and up. type/subtype, level, mode, vin, pull, enable.
    for (n, base) in [(5u64, 0xc400u64), (6, 0xc500)] {
        let id = read(keys, &mut t, 0, base + 4, 2, "gpio id");
        let rt = read(keys, &mut t, 0, base + 0x10, 1, "gpio rt");
        let cfg = read(keys, &mut t, 0, base + 0x40, 3, "gpio cfg");
        let en = read(keys, &mut t, 0, base + 0x46, 1, "gpio en");
        out!("pmg{n} id {} rt {} mode/vin/pull {} en {}", show(&id, 2), show(&rt, 1), show(&cfg, 3), show(&en, 1));
    }
    // Haptics: id, status (busy bit 1, short circuit bit 3), enable, drive settings.
    let id = read(hap, &mut t, 3, 0xc004, 2, "hap id");
    let st = read(hap, &mut t, 3, 0xc00a, 3, "hap status");
    let en = read(hap, &mut t, 3, 0xc046, 1, "hap en");
    let vol = read(hap, &mut t, 3, 0xc04c, 6, "hap cfg");
    out!("hap id {} st/per {} en {} 4c-51 {}", show(&id, 2), show(&st, 3), show(&en, 1), show(&vol, 6));
    let drive = read(hap, &mut t, 3, 0xc051, 2, "hap volt");
    out!("hap 51-52 {}", show(&drive, 2));
    // LPG channels 3, 4, 5 (blue, green, red): type/subtype and registers 0x40-0x47; TRILED.
    for (n, base) in [(3u64, 0xb300u64), (4, 0xb400), (5, 0xb500)] {
        let id = read(lpg, &mut t, 3, base + 4, 2, "lpg id");
        let r = read(lpg, &mut t, 3, base + 0x40, 8, "lpg regs");
        out!("lpg{n} id {} 40-47 {}", show(&id, 2), show(&r, 8));
    }
    let id = read(tri, &mut t, 3, 0xd004, 2, "triled id");
    let r = read(tri, &mut t, 3, 0xd045, 3, "triled regs");
    out!("triled id {} 45-47 {}", show(&id, 2), show(&r, 3));
    pins(&boot, &mut t);
    out!("pmic-inv: DONE ok {} err {}{}", t.ok, t.err, if t.err == 0 { " PASS" } else { " FAIL" });
    sys::log_written();
    0
}
