// SPDX-License-Identifier: GPL-2.0-only
//! Narrow SMC backend for the two admitted PAS ids (GPU ZAP's 13 and the IPA firmware's 15). No caller is wired
//! until platform power/firmware authorization is installed. Source checks: results/oneplus-6/port-20261111/wifi/.
use core::{arch::asm, mem::ManuallyDrop};
#[path = "qcom_scm_lock.rs"]
mod serialization;
use qcom_mdt::{
    Error, Result,
    scm::{Call, Outcome, Request, Response, State},
};
pub(super) use serialization::Serialization;
/// Owns serialization, metadata pin and platform power proof across every SMC
/// continuation. Uncertain teardown leaks these owners and keeps the gate shut;
/// only an independently proven stop/reboot may recover that quarantine.
/// The enclosing PAS session must retain another metadata owner after a
/// successful InitImage until actual AuthAndReset/Shutdown completion.
pub(super) struct Engine<M, P> {
    call: Call,
    serialization: Option<Serialization>,
    metadata: ManuallyDrop<M>,
    power: ManuallyDrop<P>,
}
impl<M, P> Engine<M, P> {
    /// # Safety
    /// The caller has authenticated the exact PAS authority and power epoch and
    /// validated the immutable OEM metadata/segments with qcom_mdt against the
    /// request's own Region (GPU_ZAP for PAS13, IPA_FW for PAS15). For InitImage the address is physically contiguous,
    /// 4K-aligned uncached memory; `metadata` pins it and must not already use a
    /// TZ SHM bridge. No raw user-provided SMC ID/argument reaches this method.
    /// Except for fixed read-only Request::Probe64, ARM-SMCCC64 convention
    /// and SCM clocks/bandwidth must be established. Probe64 requires its own
    /// narrow discovery authority and a successful returned A1==1 before PAS.
    /// Probe64 exposes no metadata pointer, so its opaque owners may be ().
    pub(super) unsafe fn begin(
        request: Request,
        pas: u64,
        metadata: M,
        power: P,
        now: u64,
        deadline: u64,
    ) -> Result<Self> {
        let call = Call::new(request, pas, now, deadline)?;
        let serialization = Serialization::acquire()?;
        Ok(Self {
            call,
            serialization: Some(serialization),
            metadata: ManuallyDrop::new(metadata),
            power: ManuallyDrop::new(power),
        })
    }
    pub(super) fn ever_issued(&self) -> bool {
        !self.call.never_issued()
    }
    pub(super) fn state(&self) -> State {
        self.call.state()
    }
    pub(super) fn outcome(&self) -> Option<Outcome> {
        self.call.outcome()
    }
    /// Diagnostic snapshot of the response already captured by step(). No SMC.
    pub(super) fn last_response(&self) -> Option<Response> {
        self.call.last_response()
    }
    /// One synchronous SMC only. Software bounds retries/resumptions, not time
    /// spent inside a single secure-world instruction. Preserve the hardware
    /// reboot watchdog independently before enabling physical calls.
    pub(super) fn step(&mut self, now: u64) -> Result<State> {
        let Some(mut r) = self.call.next(now)? else {
            return Ok(self.call.state());
        };
        unsafe {
            asm!("smc #0",inlateout("x0")r[0],inlateout("x1")r[1],inlateout("x2")r[2],inlateout("x3")r[3],
                 inlateout("x4")r[4],inlateout("x5")r[5],inlateout("x6")r[6],inlateout("x7")r[7],
                 clobber_abi("C"),options(nostack));
        }
        self.call.returned(
            Response {
                a0: r[0],
                a1: r[1],
                a2: r[2],
                a3: r[3],
                a6: r[6],
            },
            crate::time::now_ns(),
        )?;
        Ok(self.call.state())
    }
}
impl<M, P> Drop for Engine<M, P> {
    fn drop(&mut self) {
        if self.call.definitive() || self.call.never_issued() {
            // These are temporary call owners; the enclosing PAS session keeps
            // its own pins until firmware lifecycle completion, including errors.
            unsafe {
                ManuallyDrop::drop(&mut self.metadata);
                ManuallyDrop::drop(&mut self.power);
            }
            if let Some(serialization) = self.serialization.take() {
                unsafe {
                    serialization.release_definitive();
                }
            }
        }
        // No destructor runs for uncertain pins, power proof or serialization.
    }
}
