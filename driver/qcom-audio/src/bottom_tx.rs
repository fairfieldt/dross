// SPDX-License-Identifier: GPL-2.0-only
//! Enchilada AMIC4 only. Configuration-field operations, NOT a bus grant.
//! Linux v6.12 wcd934x.c (enums, rate, bias, interface), stock 2c2c0f10
//! wcd934x.c:4198-4230,4289-4343,4372-4524 (TX hold, mute and HPF work).
//! No deferred work: on failure reset/cutoff before any other transfer. No
//! sweep, audio result, IIR sidetone, second bias, DMIC or other input route.
use crate::{Error, Result};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Device {
    Codec,
    Interface,
}
use Device::{Codec as C, Interface as I};
/// Kernel owner admits these two logical devices for one generation. Every
/// operation, including waits, has the lease absolute deadline and guard. Only
/// the trusted owner may implement this; never connect a userspace register API.
pub trait Backend {
    fn check_lease(&self) -> Result<()>;
    fn check_off(&mut self) -> Result<()>;
    fn read(&mut self, d: Device, reg: u16) -> Result<u8>;
    fn write(&mut self, d: Device, reg: u16, v: u8) -> Result<()>;
    fn delay_us(&mut self, min: u32) -> Result<()>;
    fn force_off(&mut self);
}
const BIAS: u16 = 0x0622;
const ADC: u16 = 0x0611;
const POWER_PAIR: u16 = 0x0610;
const SELECT: u16 = 0x0727;
const CTL: u16 = 0x0a31;
const CFG: u16 = 0x0a32;
const GAIN: u16 = 0x0a34;
const GO: u16 = 0x0a39;
const AMUX: u16 = 0x0d1d;
const DMUX: u16 = 0x0d1e;
const ROUTER: u16 = 0x0d3a;
fn update(b: &mut impl Backend, d: Device, r: u16, mask: u8, val: u8) -> Result<()> {
    b.check_lease()?;
    let old = b.read(d, r)?;
    let next = (old & !mask) | (val & mask);
    b.check_lease()?;
    b.write(d, r, next)?;
    b.check_lease()?;
    if b.read(d, r)? & mask != val & mask {
        return Err(Error::Readback);
    }
    Ok(())
}
fn pulse(b: &mut impl Backend) -> Result<()> {
    update(b, C, GO, 2, 2)?;
    b.delay_us(1000)?;
    update(b, C, GO, 2, 0)
}
pub struct Active<'a, B: Backend> {
    bus: &'a mut B,
    live: bool,
}
impl<'a, B: Backend> Active<'a, B> {
    /// Only under an exclusive, already-clocked codec + trusted on-screen
    /// indicator and hard cutoff. SLIMbus data-channel setup is a separate
    /// operation. Interface addresses below are *logical*, not PGD offsets.
    pub fn start(b: &'a mut B) -> Result<Self> {
        b.check_lease()?;
        let result = (|| {
            b.check_off()?;
            // The two power-level bits for ADC4 are in its *pair's* first register.
            let p = (b.read(C, POWER_PAIR)? >> 5) & 3;
            let power = [2, 0, 4, 0][p as usize];
            let hpf = b.read(C, CFG)? & 0x60;
            if hpf == 0x60 || hpf == 0x40 {
                return Err(Error::Unsupported);
            } // no stock delayed hold release for an initial 150 Hz corner
            for (r, m, v) in [
                (SELECT, 0x80, 0),
                (AMUX, 7, 4),
                (CFG, 0x80, 0),
                (DMUX, 3, 1),
                (ROUTER, 3, 2),
                (CTL, 0xf, 4),
                (ADC, 0x1f, 12),
                (CFG, 6, power),
                (CTL, 0x10, 0x10),
                (BIAS, 0x3f, 16),
                (BIAS, 0xc0, 0x40),
            ] {
                update(b, C, r, m, v)?;
            }
            b.delay_us(1000)?;
            update(b, C, ADC, 0x20, 0x20)?;
            update(b, C, ADC, 0x80, 0x80)?;
            update(b, C, CTL, 0x20, 0x20)?;
            update(b, C, CFG, 0x60, 0x40)?;
            pulse(b)?;
            update(b, C, GAIN, 0xff, 0)?; // mixer value 84 = 0 dB, signed range starts at -84
            b.delay_us(40_000)?;
            update(b, C, CTL, 0x10, 0)?;
            b.delay_us(260_000)?;
            update(b, C, ADC, 0x20, 0)?;
            update(b, C, CFG, 0x60, hpf)?;
            pulse(b)?;
            // Mono TX0, watermark 12 bytes, only port bit 0.
            update(b, I, 0x100, 0xff, 1)?;
            update(b, I, 0x101, 0xff, 0)?;
            update(b, I, 0x50, 0xff, 5)?;
            b.check_lease()
        })();
        if let Err(e) = result {
            b.force_off();
            return Err(e);
        }
        Ok(Self { bus: b, live: true })
    }
    pub fn stop(mut self) -> Result<()> {
        let b = &mut *self.bus;
        update(b, I, 0x50, 0xff, 0)?;
        update(b, C, CTL, 0x10, 0x10)?;
        update(b, C, CTL, 0x20, 0)?;
        update(b, C, ADC, 0x80, 0)?;
        update(b, C, BIAS, 0xc0, 0)?;
        update(b, C, CFG, 6, 0)?;
        update(b, C, CTL, 0x10, 0)?;
        update(b, I, 0x100, 0xff, 0)?;
        update(b, C, ROUTER, 3, 0)?;
        update(b, C, AMUX, 7, 0)?;
        b.check_off()?;
        self.live = false;
        Ok(())
    }
}
impl<B: Backend> Drop for Active<'_, B> {
    fn drop(&mut self) {
        if self.live {
            self.bus.force_off()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Model {
        codec: [u8; 0xe00],
        iface: [u8; 0x103],
        reset: bool,
        at: usize,
        fail: usize,
        us: u32,
    }
    impl Default for Model {
        fn default() -> Self {
            Self { codec: [0; 0xe00], iface: [0; 0x103], reset: false, at: 0, fail: usize::MAX, us: 0 }
        }
    }
    impl Model {
        fn step(&mut self) -> Result<()> {
            self.at += 1;
            if self.at == self.fail { Err(Error::Timeout) } else { Ok(()) }
        }
    }
    impl Backend for Model {
        fn check_lease(&self) -> Result<()> {
            if self.reset { Err(Error::Poisoned) } else { Ok(()) }
        }
        fn check_off(&mut self) -> Result<()> {
            self.step()?;
            for (r, m) in crate::enchilada_off::PLAN {
                if self.codec[r as usize] & m != 0 {
                    return Err(Error::Active);
                }
            }
            Ok(())
        }
        fn read(&mut self, d: Device, r: u16) -> Result<u8> {
            self.step()?;
            Ok(match d {
                C => self.codec[r as usize],
                I => self.iface[r as usize],
            })
        }
        fn write(&mut self, d: Device, r: u16, v: u8) -> Result<()> {
            self.step()?;
            match d {
                C => self.codec[r as usize] = v,
                I => self.iface[r as usize] = v,
            }
            Ok(())
        }
        fn delay_us(&mut self, us: u32) -> Result<()> {
            self.step()?;
            self.us += us;
            Ok(())
        }
        fn force_off(&mut self) {
            self.reset = true;
            self.codec.fill(0);
            self.iface.fill(0)
        }
    }
    fn cycle(m: &mut Model) -> Result<()> {
        let a = Active::start(m)?;
        assert_eq!(a.bus.codec[0x622], 0x50);
        assert_eq!(a.bus.codec[0x611], 0x8c);
        assert_eq!(a.bus.codec[0xa31], 0x24);
        assert_eq!(a.bus.iface[0x50], 5);
        a.stop()
    }
    #[test]
    fn precisely_one_bottom_path_and_every_partial_failure_forces_reset() {
        let mut m = Model::default();
        cycle(&mut m).unwrap();
        assert_eq!(m.us, 303000);
        assert!(!m.reset);
        for fail in 1..=m.at {
            let mut b = Model { fail, ..Model::default() };
            assert!(cycle(&mut b).is_err());
            assert!(b.reset);
            assert_eq!(b.at, fail);
        }
    }
}
