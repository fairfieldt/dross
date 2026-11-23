// SPDX-License-Identifier: GPL-2.0-only
//! Fajita's pack gauge, a TI BQ27411 at 0x55 on GENI I2C SE10, served read-only to powerd.
//!
//! The kernel hands out mechanism only (qcom_gauge_power.rs): power profile 9 (the QUP clocks and votes, no rail: the
//! gauge runs from the pack), SE10's registers once that is held, and the two bus pads (GPIO55/56). Here: the pad mux,
//! the engine, the gauge identity and the four reads the charge owner needs. Nothing can choose an address or a
//! command: `qcom_geni::bq27` fixes 0x55 (the Dash MCU at 0x26 shares this bus) and reads only standard commands and
//! the sealed CONTROL_STATUS query. No gauge configuration, data flash, seal or mode change.
//!
//! Protocol: one `dross_abi::pmic::Request` (op below, a = b = 0, an absolute deadline) with exactly one fresh reply
//! channel attached; the answer is `pmic::reply` on that channel. Source for the register map and the decodes:
//! phone/plans/battery-charging.md, OnePlus R11 bq27541_fuelgauger.c, TI SLUUAS7B.
#![cfg_attr(not(test), no_std)]
use dross_rt::{Error, Handle, abi::pmic, sys};
use qcom_geni::{I2c, bq27};

/// `mv | (decicelsius as u16) << 16 | (ma as u16) << 32 | percent << 48`; current positive into the pack.
pub const SAMPLE: u64 = 1;
/// `control_status | flags << 16` (BQ27411 sealed CONTROL_STATUS and Flags).
pub const STATUS: u64 = 2;
/// `remaining_mah | full_mah << 16`.
pub const CAPACITY: u64 = 3;
/// `opconfig | internal_dk << 16 | used_dk << 32` (decikelvin; TEMPS in OpConfig says whether Temperature is host-set).
pub const THERMOMETRY: u64 = 4;

/// A client of the gauge service. Each request gets its own reply channel, so a timed-out request can never deliver an
/// old reply to a later one.
#[derive(Clone, Copy)]
pub struct Client(pub Handle);
impl Client {
    pub fn call_until(self, op: u64, deadline: u64) -> Result<u64, Error> {
        if sys::clock() >= deadline {
            return Err(Error::TimedOut);
        }
        let (rx, tx) = sys::channel_create()?;
        let request = pmic::Request { deadline, op, a: 0, b: 0 };
        let sent = sys::channel_write(self.0, &request.encode(), &[tx]);
        if sent.is_err() {
            let _ = sys::close(tx);
        }
        let reply = sent.and_then(|()| {
            let mut bytes = [0; pmic::REPLY_BYTES];
            let (n, _) = sys::channel_read(rx, &mut bytes, &mut [], deadline)?;
            pmic::decode_reply(&bytes[..n])
        });
        let _ = sys::close(rx);
        reply
    }
    pub fn call(self, op: u64) -> Result<u64, Error> {
        self.call_until(op, sys::after_ms(1000))
    }
}

/// Admission of one request before the bus: the op, empty arguments and a deadline still ahead.
pub fn admit(request: pmic::Request, now: u64) -> Result<u64, Error> {
    if now >= request.deadline {
        return Err(Error::TimedOut);
    }
    if request.a != 0 || request.b != 0 {
        return Err(Error::InvalidArgs);
    }
    match request.op {
        SAMPLE | STATUS | CAPACITY | THERMOMETRY => Ok(request.op),
        _ => Err(Error::AccessDenied),
    }
}

pub fn pack_sample(p: &bq27::Pack) -> u64 {
    u64::from(p.millivolts)
        | u64::from(p.decicelsius as u16) << 16
        | u64::from(p.milliamps as u16) << 32
        | u64::from(p.percent) << 48
}

/// The fields of a `SAMPLE` reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub millivolts: u16,
    pub decicelsius: i16,
    pub milliamps: i16,
    pub percent: u8,
}
pub fn unpack_sample(v: u64) -> Sample {
    Sample { millivolts: v as u16, decicelsius: (v >> 16) as i16, milliamps: (v >> 32) as i16, percent: (v >> 48) as u8 }
}

/// What a bus failure is reported as; the service then ends its run.
pub fn bus_error(_: qcom_geni::Error) -> Error {
    Error::NoResources
}

/// One admitted op against the identified gauge. `settle` waits at least 66 us (the CONTROL query's settle time).
pub fn read(gauge: bq27::Gauge, bus: &mut impl I2c, op: u64, settle: impl FnOnce()) -> Result<u64, qcom_geni::Error> {
    Ok(match op {
        SAMPLE => pack_sample(&gauge.sample(bus)?),
        STATUS => {
            let (control, flags) = gauge.status(bus, settle)?;
            u64::from(control) | u64::from(flags) << 16
        }
        CAPACITY => {
            let (remaining, full) = gauge.capacity(bus)?;
            u64::from(remaining) | u64::from(full) << 16
        }
        THERMOMETRY => {
            let (op, internal, used) = gauge.thermometry(bus)?;
            u64::from(op) | u64::from(internal) << 16 | u64::from(used) << 32
        }
        _ => return Err(qcom_geni::Error::BadRequest),
    })
}

/// The two bus pads (TLMM CTL at 0, IO at 4, INTR_CFG at 8), GPIO55 then GPIO56.
pub trait Pads {
    fn read(&mut self, pad: usize, offset: u32) -> u32;
    fn write_ctl(&mut self, pad: usize, value: u32);
}
pub type PadState = (u32, u32, u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadRefused {
    /// Not idle GPIO or qup10 (bq27::active_pads): a low line, an output, an interrupt or another function.
    Inherited([PadState; 2]),
    /// Changed between the two reads before our write.
    Moved(usize),
    /// Not the active state after the write.
    After([PadState; 2]),
}
fn state(p: &mut impl Pads, i: usize) -> PadState {
    (p.read(i, 0), p.read(i, 4), p.read(i, 8))
}
/// Stock qupv3_se10_i2c_active on both pads: decide for both before writing either, write only CTL and only if it
/// differs, then require the active mux, a high line and no interrupt on each. Returns the states found.
pub fn activate_pads(p: &mut impl Pads) -> Result<[PadState; 2], PadRefused> {
    let before = [state(p, 0), state(p, 1)];
    let want = bq27::active_pads(before).map_err(|_| PadRefused::Inherited(before))?;
    for i in 0..2 {
        if state(p, i) != before[i] {
            return Err(PadRefused::Moved(i));
        }
        if before[i].0 != want[i] {
            p.write_ctl(i, want[i]);
        }
    }
    let after = [state(p, 0), state(p, 1)];
    if after.iter().zip(want).any(|(&(ctl, line, intr), value)| ctl != value || line & 1 == 0 || intr & 0x101 != 0) {
        return Err(PadRefused::After(after));
    }
    Ok(before)
}

#[cfg(test)]
mod tests;
