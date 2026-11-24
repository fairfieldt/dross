// SPDX-License-Identifier: GPL-2.0-only
//! The Fajita charge owner's device logic over a bus owner's narrow PMIC window. `normal` is what
//! powerd runs: normal charging to full, the PMIC's own charger doing CC/CV, termination and JEITA.
//! `unwind` takes back a charge an earlier owner run left. `hold`, `pulse`, `refresh` and `cutoff`
//! are the bounded low-charge recovery trials #2250 qualified the hardware with; nothing runs them
//! now. See `dross/phone/plans/battery-charging.md`.
#![no_std]
pub mod cutoff;
pub mod hold;
pub mod normal;
pub mod pulse;
pub mod refresh;
pub mod unwind;
use pmi8998_battery::{
    Reader, Sample,
    decode::Summary,
    recovery::{self, External, Port, Refusal},
    regs,
};
/// Bounded access to PMI8998's own slave, supplied by the process that owns the PMIC bus.
/// Nothing here can address another slave or any other register set.
pub trait Access {
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()>;
    fn write(&mut self, address: u16, data: &[u8]) -> Result<(), ()>;
}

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
struct Raw<'a, A>(&'a mut A);
impl<A: Access> Reader for Raw<'_, A> {
    type Error = ();
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        self.0.read(address, out)
    }
}
struct Charger<'a, A, S> {
    arb: &'a mut A,
    safety: &'a mut S,
}
impl<A: Access, S: Safety> Port for Charger<'_, A, S> {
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
        self.arb.read(regs::FAST_CHARGE_CURRENT_CFG, &mut f).map_err(|_| Refusal::Readback)?;
        self.arb.read(regs::BATTERY_CHARGER_STATUS_4, &mut post).map_err(|_| Refusal::Readback)?;
        Ok((f[0], post[0]))
    }
    fn set_trial_100ma(&mut self) -> Result<(), Refusal> {
        const RAW: u8 = (recovery::TRIAL_MA as u32 * 1000 / regs::CURRENT_STEP_UA) as u8;
        self.arb.write(regs::FAST_CHARGE_CURRENT_CFG, &[RAW]).map_err(|_| Refusal::Readback)
    }
    fn set_zero(&mut self) -> Result<(), Refusal> {
        self.arb.write(regs::FAST_CHARGE_CURRENT_CFG, &[0]).map_err(|_| Refusal::Readback)
    }
}
/// One bounded attempt. On any ambiguous stop do not retry or release the independent cutoff.
/// Only the APPS-owned CHGR peripheral may be addressed for a write; the arbiter also checks its
/// own EE on each transaction. R11 smb-lib.c:113-119: FCC is not a secure register. No unlock.
pub fn run<A: Access>(arb: &mut A, safety: &mut impl Safety) -> Result<(), Refusal> {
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
