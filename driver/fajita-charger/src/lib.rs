// SPDX-License-Identifier: GPL-2.0-only
//! Device transaction for a qualified Fajita owner. No generic PMIC access is released to a
//! client. This is not in the installed image: see `dross/phone/plans/battery-charging.md`.
#![no_std]
pub mod cutoff;
pub mod hold;
pub mod pulse;
pub mod refresh;
use pmi8998_battery::{
    Reader, SLAVE, Sample,
    decode::Summary,
    recovery::{self, External, Port, Refusal},
    regs,
};
use qcom_spmi::{Arbiter, Regs};

/// Board owner's fresh TI gauge, independent physical cutoff and monotonic clock. The physical
/// cutoff must stop charge by the given absolute deadline without any AP execution or further
/// bus transactions and must remain tripped until the owner can verify zero. No software-only
/// implementation is supplied. A fixture test is not proof for a production installation.
pub trait Safety {
    fn now_ms(&self) -> u64;
    fn stops_by(&self, end_ms: u64) -> bool;
    fn pack(&mut self) -> Result<External, Refusal>;
    fn next_sample(&mut self);
}
struct Raw<'a, R>(&'a mut Arbiter<R>);
impl<R: Regs> Reader for Raw<'_, R> {
    type Error = qcom_spmi::Error;
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Self::Error> {
        self.0.read(SLAVE, address, out)
    }
}
struct Charger<'a, R, S> {
    arb: &'a mut Arbiter<R>,
    safety: &'a mut S,
}
impl<R: Regs, S: Safety> Port for Charger<'_, R, S> {
    fn now_ms(&self) -> u64 {
        self.safety.now_ms()
    }
    fn cutoff_covers(&self, end: u64) -> bool {
        self.safety.stops_by(end)
    }
    fn next_sample(&mut self) {
        self.safety.next_sample()
    }
    fn read(&mut self) -> Result<(Summary, External), Refusal> {
        let s = Sample::take(&mut Raw(self.arb)).map_err(|_| Refusal::Readback)?;
        Ok((Summary::decode(&s), self.safety.pack()?))
    }
    fn limits(&mut self) -> Result<(u8, u8), Refusal> {
        let (mut f, mut post) = ([0], [0]);
        self.arb.read(SLAVE, regs::FAST_CHARGE_CURRENT_CFG, &mut f).map_err(|_| Refusal::Readback)?;
        self.arb.read(SLAVE, regs::BATTERY_CHARGER_STATUS_4, &mut post).map_err(|_| Refusal::Readback)?;
        Ok((f[0], post[0]))
    }
    fn set_trial_100ma(&mut self) -> Result<(), Refusal> {
        const RAW: u8 = (recovery::TRIAL_MA as u32 * 1000 / regs::CURRENT_STEP_UA) as u8;
        self.arb.write(SLAVE, regs::FAST_CHARGE_CURRENT_CFG, &[RAW]).map_err(|_| Refusal::Readback)
    }
    fn set_zero(&mut self) -> Result<(), Refusal> {
        self.arb.write(SLAVE, regs::FAST_CHARGE_CURRENT_CFG, &[0]).map_err(|_| Refusal::Readback)
    }
}
/// One bounded attempt. On any ambiguous stop do not retry or release the independent cutoff.
/// Only the APPS-owned CHGR peripheral may be addressed for a write; the arbiter also checks its
/// own EE on each transaction. R11 smb-lib.c:113-119: FCC is not a secure register. No unlock.
pub fn run<R: Regs>(arb: &mut Arbiter<R>, safety: &mut impl Safety) -> Result<(), Refusal> {
    let ppid = qcom_spmi::ppid(SLAVE, regs::FAST_CHARGE_CURRENT_CFG);
    if arb.apid_for(ppid).and_then(|id| arb.entry(id)).is_none_or(|e| e.write_owner != 0) {
        return Err(Refusal::Owner);
    }
    recovery::trial(&mut Charger { arb, safety })
}
#[cfg(test)]
mod tests;

/// Which protection field refused the window, for the log. No device write.
#[macro_export]
macro_rules! diag {
    ($s:expr) => {{
        let c = $s.charger;
        if let Some(f) = $crate::diag_sink::SINK.get() {
            f(format_args!(
                "protection: jeita={}/{:x} cc={} err={:02x} range={:02x} s6={:02x} s7={:02x} btemp={} fv={} pre={} gauge-sts={:02x}",
                c.jeita_hard(), c.jeita_soft(), c.jeita_cc_comp_ma(), c.errors(), c.temp_range,
                c.status[6], c.status[7], c.battery_temp_status(), c.fv_microvolts(), c.pre_ma(), $s.gauge.temp_sts
            ));
        }
    }};
}
pub mod diag_sink {
    pub static SINK: crate::diag_sink::Sink = crate::diag_sink::Sink::new();
    pub struct Sink(core::cell::UnsafeCell<Option<fn(core::fmt::Arguments)>>);
    unsafe impl Sync for Sink {}
    impl Sink {
        pub const fn new() -> Self {
            Self(core::cell::UnsafeCell::new(None))
        }
        pub fn set(&self, f: fn(core::fmt::Arguments)) {
            unsafe { *self.0.get() = Some(f) }
        }
        pub fn get(&self) -> Option<fn(core::fmt::Arguments)> {
            unsafe { *self.0.get() }
        }
    }
}
