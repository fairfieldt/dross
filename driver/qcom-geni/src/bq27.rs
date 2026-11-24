// SPDX-License-Identifier: GPL-2.0-only
//! Fajita's external pack gauge. Operations are deliberately narrower than a general I2C interface:
//! Only DEVICE_TYPE and BQ27411 CONTROL_STATUS are queried; no gauge reset, unseal, data-flash, charge or Dash controls.
//! Source: OnePlus R11 1f584f0f, drivers/power/supply/qcom/bq27541_fuelgauger.c:47-96,391-412,1361-1380.
use crate::{Error, I2c, Result};

const ADDRESS: u8 = 0x55;
/// Stock fajita qupv3_se10_i2c_active: qup10 selector 1, 2 mA, no pull. R11
/// pinctrl-msm.c msm_pinmux_set_mux / msm_config_group_set; never change GPIO output enable,
/// interrupt routing or the output latch. A low bus or an unfamiliar mux is not ours to take.
/// Decide for *both* pads before any change, while the independent SE10 inventory says idle.
pub fn active_pads(before: [(u32, u32, u32); 2]) -> Result<[u32; 2]> {
    let mut active = [0; 2];
    for (want, (ctl, io, intr)) in active.iter_mut().zip(before) {
        let mux = (ctl >> 2) & 15;
        if ctl & (1 << 9) != 0 || intr & 0x101 != 0 || io & 1 == 0
            || !(mux == 1 || matches!(ctl & 0x1ff, 0 | 1 | 3)) {
            return Err(Error::Busy);
        }
        *want = (ctl & !0x1ff) | 4;
    }
    Ok(active)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gauge {
    Bq27411,
    Bq27541,
}

fn word(bus: &mut impl I2c, register: u8) -> Result<u16> {
    let mut b = [0; 2];
    bus.write_read(ADDRESS, &[register], &mut b)?;
    Ok(u16::from_le_bytes(b))
}

/// Caller owns an admitted, exclusively arbitrated, standard-mode SE10. `settle` must wait at least 66 us.
pub fn identify(bus: &mut impl I2c, settle: impl FnOnce()) -> Result<Gauge> {
    bus.write(ADDRESS, &[0, 1, 0])?;
    settle();
    match word(bus, 0)? {
        0x0421 => Ok(Gauge::Bq27411),
        0x0541 => Ok(Gauge::Bq27541),
        _ => Err(Error::Unsupported),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Pack {
    pub decicelsius: i16,
    pub millivolts: u16,
    pub milliamps: i16,
    pub percent: u8,
}
impl Gauge {
    /// TI bq27411-G1 SLUUAS7B tables 4-2/4-3 and section 4.4. Query status while sealed;
    /// do not change gauge power mode, calibration, thresholds, or data memory. The flags and
    /// control status layouts are NOT inferred for the BQ27541.
    pub fn status(self, bus:&mut impl I2c, settle:impl FnOnce())->Result<(u16,u16)>{
        if self!=Self::Bq27411{return Err(Error::Unsupported)}
        bus.write(ADDRESS,&[0,0,0])?;settle();Ok((word(bus,0)?,word(bus,6)?))
    }
    /// TI SLUUAS7B §§4.7–4.8, read-only standard RemainingCapacity/FullChargeCapacity
    /// in mAh. Not the Data Memory commands. No read selector is followed by write data.
    pub fn capacity(self,bus:&mut impl I2c)->Result<(u16,u16)>{
        if self!=Self::Bq27411{return Err(Error::Unsupported)}
        let remaining=word(bus,0x0c)?;let full=word(bus,0x0e)?;
        if !(1000..=5000).contains(&full)||remaining>full{return Err(Error::Malformed)}Ok((remaining,full))
    }
    /// BQ27411-G1 SLUUAS7B §§2.2, 4.2, 4.14 and 5.1. TEMPS determines if
    /// Temperature() is a host value; InternalTemperature() is the gauge IC itself.
    /// They are not two independent thermometers. No control, flash or mode write.
    pub fn thermometry(self,bus:&mut impl I2c)->Result<(u16,u16,u16)>{
        if self!=Self::Bq27411{return Err(Error::Unsupported)}
        let op=word(bus,0x3a)?;let internal=word(bus,0x1e)?;let used=word(bus,2)?;
        if !(2300..=3700).contains(&internal)||!(2300..=3700).contains(&used){return Err(Error::Malformed)}
        Ok((op,internal,used))
    }
    /// Never replace a failed temperature read with a cached or nominal temperature.
    pub fn sample(self, bus: &mut impl I2c) -> Result<Pack> {
        let (temp, volt, avg, soc) = match self {
            Self::Bq27411 => (0x02, 0x04, 0x10, 0x1c),
            Self::Bq27541 => (0x06, 0x08, 0x14, 0x2c),
        };
        let dk = word(bus, temp)?;
        let mv = word(bus, volt)?;
        let ma = word(bus, avg)? as i16;
        let pct = word(bus, soc)?;
        if !(2331..=3731).contains(&dk) || !(2000..=4600).contains(&mv) || pct > 100 {
            return Err(Error::Malformed);
        }
        Ok(Pack { decicelsius: dk as i16 - 2731, millivolts: mv, milliamps: ma, percent: pct as u8 })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stock_idle_gpio_or_qup_only_and_preserve_reserved_fields() {
        for c in [0, 1, 3, 4, 0xc7] {assert_eq!(active_pads([(c|0x1000,1,0),(4,1,0)]), Ok([0x1004,4]));}
        for denied in [(8,1,0),(0x204,1,0),(0x41,1,0),(1,0,0),(4,1,1),(3,1,0x100)] {
            assert_eq!(active_pads([(1,1,0), denied]),Err(Error::Busy));
        }
    }
    struct Bus {
        reads: std::collections::VecDeque<(u8, Result<u16>)>,
        queries: usize,
    }
    impl I2c for Bus {
        fn write(&mut self, a: u8, b: &[u8]) -> Result<()> {
            assert_eq!(a,0x55);assert!(matches!(b,[0,0,0] | [0,1,0]));
            self.queries += 1;
            Ok(())
        }
        fn write_read(&mut self, a: u8, b: &[u8], out: &mut [u8]) -> Result<()> {
            let (r, w) = self.reads.pop_front().unwrap();
            assert_eq!((a, b), (0x55, &[r][..]));
            out.copy_from_slice(&w?.to_le_bytes());
            Ok(())
        }
    }
    #[test]
    fn only_bq27411_reports_sealed_status_and_flags() {
        let mut bus=Bus{reads:[(0,Ok(0x2090)),(6,Ok(0x0f))].into(),queries:0};
        assert_eq!(Gauge::Bq27541.status(&mut bus,||panic!()),Err(Error::Unsupported));
        assert_eq!(Gauge::Bq27411.status(&mut bus,||{}),Ok((0x2090,0xf)));assert_eq!(bus.queries,1);
    }
    #[test]
    fn only_the_identified_map_is_used() {
        for (id, regs) in [(0x421, [2, 4, 16, 28]), (0x541, [6, 8, 20, 44])] {
            let mut bus = Bus {
                reads: [
                    (0, Ok(id)),
                    (regs[0], Ok(2987)),
                    (regs[1], Ok(3551)),
                    (regs[2], Ok((-15i16) as u16)),
                    (regs[3], Ok(3)),
                ]
                .into(),
                queries: 0,
            };
            let g = identify(&mut bus, || {}).unwrap();
            assert_eq!(
                g.sample(&mut bus).unwrap(),
                Pack { decicelsius: 256, millivolts: 3551, milliamps: -15, percent: 3 }
            );
            assert!(bus.reads.is_empty());
            assert_eq!(bus.queries, 1);
        }
    }
    #[test]
    fn implausible_pack_fields_do_not_become_a_sample() {
        for (temp, mv, soc) in [(0, 3550, 3), (2971, 0xffff, 3), (2971, 3550, 101)] {
            let mut bus = Bus { reads: [(2, Ok(temp)), (4, Ok(mv)), (16, Ok(0)), (28, Ok(soc))].into(), queries: 0 };
            assert_eq!(Gauge::Bq27411.sample(&mut bus), Err(Error::Malformed));
        }
    }
    #[test]
    fn thermometry_keeps_host_value_distinct_and_never_writes() {
        for op in [0x400,0x401] {let mut b=Bus{reads:[(0x3a,Ok(op)),(0x1e,Ok(3032)),(2,Ok(2982))].into(),queries:0};
            assert_eq!(Gauge::Bq27541.thermometry(&mut b),Err(Error::Unsupported));
            assert_eq!(Gauge::Bq27411.thermometry(&mut b),Ok((op,3032,2982)));assert_eq!(b.queries,0);}}
    #[test]
    fn capacity_reads_two_standard_word_pairs_with_no_control_command() {
        for (remaining,full,want) in [(103,3400,Ok((103,3400))),(4000,3400,Err(Error::Malformed)),(0,0,Err(Error::Malformed))]{
            let mut b=Bus{reads:[(0xc,Ok(remaining)),(0xe,Ok(full))].into(),queries:0};
            assert_eq!(Gauge::Bq27541.capacity(&mut b),Err(Error::Unsupported));assert_eq!(Gauge::Bq27411.capacity(&mut b),want);assert_eq!(b.queries,0);}}
    #[test]
    fn unknown_gauge_and_temperature_read_failure_stop() {
        let mut bus = Bus { reads: [(0, Ok(0xffff))].into(), queries: 0 };
        assert_eq!(identify(&mut bus, || {}), Err(Error::Unsupported));
        bus.reads.push_back((2, Err(Error::Nack)));
        assert_eq!(Gauge::Bq27411.sample(&mut bus), Err(Error::Nack));
    }
}
