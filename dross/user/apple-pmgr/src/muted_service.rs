// SPDX-License-Identifier: GPL-2.0-only
//! One private attempt. Initialization failure preserves the shared event loop.
use crate::diagnostic::Diagnostic;
#[cfg(feature = "native")]
use crate::diagnostic::Site;
use crate::{
    client::check_channel,
    engine::{Engine, Registers},
    muted::{self, Capture, Request},
};
use admac_muted_plan::Fault;
use dross_rt::{Error, Handle, sys};
pub trait Backend<R: Registers> {
    type Owner;
    fn diagnostic(&self, _owner: Option<&Self::Owner>) -> Diagnostic {
        Diagnostic::default()
    }
    fn open(&mut self, r: Request) -> Result<Self::Owner, Fault>;
    fn run(
        &mut self,
        owner: &mut Self::Owner,
        engine: &mut Engine<R>,
        r: Request,
    ) -> (Result<[u32; 2], Fault>, bool, Capture);
}
pub struct Attempt<T> {
    pub owner: Option<T>,
    used: bool,
}
impl<T> Attempt<T> {
    pub const fn new() -> Self {
        Self {
            owner: None,
            used: false,
        }
    }
    pub fn used(&self) -> bool {
        self.used
    }
    pub fn execute<R: Registers, B: Backend<R, Owner = T>>(
        &mut self,
        backend: &mut B,
        engine: &mut Engine<R>,
        r: Request,
    ) -> (Result<[u32; 2], Fault>, bool, Capture) {
        if self.used {
            return (Err(Fault::Reused), false, Capture::default());
        }
        self.used = true;
        match backend.open(r) {
            Ok(owner) => self.owner = Some(owner),
            Err(f) => {
                engine.retain_muted_failure();
                return (Err(f), false, Capture::default());
            }
        }
        let result = backend.run(self.owner.as_mut().unwrap(), engine, r);
        if result.0.is_err() {
            engine.retain_muted_failure();
        }
        result
    }
}
pub struct Session<B, T> {
    channel: Handle,
    boot: u64,
    pub backend: B,
    pub attempt: Attempt<T>,
}
impl<B, T> Session<B, T> {
    pub fn new(channel: Handle, boot: u64, backend: B) -> Result<Self, Error> {
        check_channel(channel)?;
        Ok(Self {
            channel,
            boot,
            backend,
            attempt: Attempt::new(),
        })
    }
    pub fn poll<R: Registers>(&mut self, engine: &mut Engine<R>)
    where
        B: Backend<R, Owner = T>,
    {
        if self.attempt.used() {
            return;
        }
        let mut bytes = [0; muted::REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let received = sys::channel_read(self.channel, &mut bytes, &mut handles, 0);
        match received {
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Ok((n, h)) => {
                // Unexpected handles remain in the process table, including on failure.
                if let Some(r) = Request::decode(&bytes[..n], h, self.boot, sys::clock()) {
                    let (result, store, capture) =
                        self.attempt.execute(&mut self.backend, engine, r);
                    let diagnostic = self.backend.diagnostic(self.attempt.owner.as_ref());
                    let frame = muted::diagnostic_reply(
                        r,
                        1,
                        result,
                        store,
                        sys::clock(),
                        capture,
                        diagnostic,
                    );
                    if sys::channel_write(self.channel, &frame, &[]).is_err() {
                        engine.retain_muted_failure();
                    }
                    return;
                }
            }
            Err(_) => {}
        }
        self.attempt.used = true;
    }
}
#[cfg(feature = "native")]
pub struct NativeBackend {
    pub channel: Handle,
    pub deny: Option<Handle>,
    pub transport: Option<Handle>,
    pub boot: u64,
    pub diagnostic: Diagnostic,
    pub guard_pmgr: Option<Handle>,
}
#[cfg(feature = "native")]
impl<R: Registers> Backend<R> for NativeBackend {
    type Owner = crate::muted_native::Native;
    fn diagnostic(&self, owner: Option<&Self::Owner>) -> Diagnostic {
        let mut d = owner.map_or(self.diagnostic, |o| o.diagnostic());
        d.policy = self.diagnostic.policy;
        d
    }
    fn open(&mut self, r: Request) -> Result<Self::Owner, Fault> {
        self.diagnostic.site = Site::Capsules;
        crate::muted_native::Native::open_diagnosed(
            self.deny.ok_or(Fault::Binding)?,
            self.transport.ok_or(Fault::Binding)?,
            self.boot,
            muted::SOURCE,
            r.deadline,
            &mut self.diagnostic,
        )
    }
    fn run(
        &mut self,
        owner: &mut Self::Owner,
        engine: &mut Engine<R>,
        r: Request,
    ) -> (Result<[u32; 2], Fault>, bool, Capture) {
        let armed = owner.arm_channel(self.channel, r.session, r.deadline);
        let mut plan = admac_muted_plan::Plan::new(owner.binding, owner.before);
        let enrolled = armed.and_then(|_| {
            self.guard_pmgr
                .map(|pmgr| owner.kernel_enroll(pmgr, self.channel, r.deadline))
                .transpose()
        });
        let mut guard_request = None;
        let result = enrolled
            .and_then(|request| {
                guard_request = request;
                owner.diagnostic.enter(Site::Policy);
                engine.muted_probe(&mut plan, owner, r.deadline)
            })
            .and_then(|sizes| {
                if let Some(request) = guard_request {
                    owner.kernel_capture_pair(request)?;
                }
                Ok(sizes)
            });
        self.diagnostic.policy = plan.diagnostic_step;
        if result.is_err() && owner.diagnostic.site == Site::GuardComplete {
            owner.diagnostic.enter(Site::Policy);
        }
        (result, plan.attempted_store, owner.capture())
    }
}
#[cfg(test)]
mod tests;
