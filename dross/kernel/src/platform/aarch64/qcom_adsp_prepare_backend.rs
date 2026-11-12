// SPDX-License-Identifier: GPL-2.0-only
//! Fixed cold PAS1 instruction boundary on the one shared SCM serialization lane.
//! Only kernel-owned metadata PA enters the pure fixed InitImage call; no user PA, DSP/SMEM mapping or PAS13 Engine is accepted.
use super::super::qcom_scm::Serialization;
use dross_abi::Error;
use qcom_audio::pas_prepare::{Call, Request, Response, State};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Diagnostic {
    pub request: Option<Request>,
    pub state: Option<State>,
    pub response: Option<Response>,
    pub issued: u32,
}
pub(super) struct Backend {
    lane: Option<Serialization>,
    call: Option<Call>,
    diagnostic: Diagnostic,
    init_metadata: Option<u64>,
}
/// Not constructible from a wrapper return, boolean or unissued response.
pub(super) struct InitializedReturn {
    _private: (),
}
pub(super) struct AuthReturn { _private: () }
fn error(e: qcom_audio::pas_prepare::Error) -> Error {
    use qcom_audio::pas_prepare::Error as E;
    match e {
        E::Deadline => Error::TimedOut,
        E::Unsupported => Error::NotSupported,
        E::Transport(-4) => Error::NotSupported,
        E::Transport(_) | E::Secure(_) => Error::AccessDenied,
        E::State => Error::InvalidArgs,
        E::Uncertain => Error::Busy,
    }
}
impl Backend {
    pub(super) fn claim() -> Result<Self, Error> {
        let lane = Serialization::acquire().map_err(|_| Error::Busy)?;
        Ok(Self {
            lane: Some(lane),
            call: None,
            diagnostic: Diagnostic::default(),
            init_metadata: None,
        })
    }
    pub(super) fn diagnostic(&self) -> Diagnostic {
        self.diagnostic
    }
    pub(super) fn call(&self) -> Result<&Call, Error> {
        self.call.as_ref().ok_or(Error::InvalidArgs)
    }
    /// The enclosing pinned native session owns actual process/power/recovery.
    /// Verification occurs before and after every issue/resume and backoff.
    pub(super) fn execute(
        &mut self,
        call: Call,
        mut verify: impl FnMut(u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.lane.is_none() {
            return Err(Error::AccessDenied);
        }
        if self
            .call
            .as_ref()
            .is_some_and(|c| !c.definitive() && c.issued() != 0)
        {
            return Err(Error::Busy);
        }
        self.diagnostic.request = Some(call.request());
        self.diagnostic.response = None;
        self.call = Some(call);
        loop {
            let call = self.call.as_mut().ok_or(Error::InvalidArgs)?;
            verify(call.deadline())?;
            let next = call.next(crate::time::now_ns());
            self.diagnostic.state = Some(call.state());
            let frame = next.map_err(error)?;
            if let Some(frame) = frame {
                // Commit before the potentially nonreturning instruction. The
                // static session already pins this backend, guard and owners.
                self.diagnostic.issued = self
                    .diagnostic
                    .issued
                    .checked_add(1)
                    .ok_or(Error::OutOfRange)?;
                // Bounded diagnostics use only the tracked request/ordinal.
                // Print the initial issue and first three continuations, so a
                // firmware retry cannot turn console work into an unbound loop.
                let traced = call.issued() <= 4;
                if traced {
                    crate::println!(
                        "qcom-adsp-prepare: issue {:?} ordinal={} state={:?}",
                        call.request(),
                        call.issued(),
                        call.state()
                    );
                }
                let response = invoke(frame);
                self.diagnostic.response = Some(response);
                if traced {
                    crate::println!(
                        "qcom-adsp-prepare: return {:?} ordinal={} raw={:?}",
                        call.request(),
                        call.issued(),
                        response
                    );
                }
                let returned = call.returned(response, crate::time::now_ns());
                self.diagnostic.state = Some(call.state());
                returned.map_err(error)?;
                // A late definitive return can release the lane, but never
                // publishes initialized state after its actual deadline.
                verify(call.deadline())?;
            }
            if call.definitive() {
                if let Request::InitImage { metadata_address } = call.request() {
                    if call.response().is_some_and(|r| r.a0 == 0 && r.a1 == 0) {
                        self.init_metadata = Some(metadata_address);
                    }
                }
                return Ok(());
            }
            // There is no held spin lock: the statically pinned session uses a
            // non-spinning exclusive transaction. Keep the original bounded
            // poll/deadline; preemption is explicitly enabled at the actual
            // secure instruction below, never inferred from a retry window.
            core::hint::spin_loop();
        }
    }
    pub(super) fn initialized_return(
        &self,
        owned_metadata_address: u64,
    ) -> Result<InitializedReturn, Error> {
        let call = self.call()?;
        let r = call.response().ok_or(Error::AccessDenied)?;
        if self.init_metadata != Some(owned_metadata_address)
            || call.request() != Request::MemSetup
            || call.issued() == 0
            || call.state() != State::Complete
            || r.a0 != 0
            || r.a1 != 0
        {
            return Err(Error::AccessDenied);
        }
        Ok(InitializedReturn { _private: () })
    }
    pub(super) fn claim_auth_lane(&mut self, owned_metadata_address: u64) -> Result<(), Error> {
        self.initialized_return(owned_metadata_address)?;
        if self.lane.is_some() { return Err(Error::Busy); }
        self.lane = Some(Serialization::acquire().map_err(|_|Error::Busy)?);
        Ok(())
    }
    pub(super) fn auth_return(&self) -> Result<AuthReturn, Error> {
        let call=self.call()?;
        let response=call.response().ok_or(Error::AccessDenied)?;
        if call.request()!=Request::AuthAndReset || call.issued()==0 || call.state()!=State::Complete
            || response.a0!=0 || response.a1!=0 {return Err(Error::AccessDenied)}
        Ok(AuthReturn{_private:()})
    }
    /// Explicit release only after definitive return or no issued instruction.
    /// Uncertain continuations keep the SAME lane owned until hardware reset.
    pub(super) fn release_definitive(&mut self) -> Result<(), Error> {
        if self
            .call
            .as_ref()
            .is_some_and(|c| c.issued() != 0 && !c.definitive())
        {
            return Err(Error::Busy);
        }
        let lane = self.lane.take().ok_or(Error::AccessDenied)?;
        // SAFETY: the actual tracked call above proves definitive/no-issue.
        unsafe {
            lane.release_definitive();
        }
        Ok(())
    }
}
#[cfg(not(test))]
fn invoke(mut r: [u64; 8]) -> Response {
    let saved_daif: u64;
    unsafe {
        // Matching R11 scm_call2 requires preemptible context. The exclusive
        // pinned transaction owns no spin lock, handle table, power registry,
        // AOP or BootGuard lock here. Permit nested IRQ/FIQ scheduling across
        // the standard secure call, then restore the caller's exact DAIF.
        core::arch::asm!("mrs {saved}, daif", "msr daifclr, #3", "isb",
            saved=out(reg)saved_daif, options(nostack));
        core::arch::asm!("smc #0",inlateout("x0")r[0],inlateout("x1")r[1],inlateout("x2")r[2],inlateout("x3")r[3],
            inlateout("x4")r[4],inlateout("x5")r[5],inlateout("x6")r[6],inlateout("x7")r[7],clobber_abi("C"),options(nostack));
        core::arch::asm!("msr daif, {saved}", "isb",
            saved=in(reg)saved_daif, options(nostack));
    }
    Response {
        a0: r[0],
        a1: r[1],
        a2: r[2],
        a3: r[3],
        a6: r[6],
    }
}
#[cfg(test)]
fn invoke(r: [u64; 8]) -> Response {
    super::qcom_adsp_prepare_tests::invoke(r)
}
// No Drop release: an unfinished instruction/continuation is never undone by
// dropping a Rust owner. The native session keeps the backend pinned to reset.
