// SPDX-License-Identifier: GPL-2.0-only
//! Trusted native owner only: kernel status plus independent fresh RO loads.
//! QUERY is used for exact owner/epoch/closure, never hardware freshness.
extern crate alloc;
use crate::diagnostic::{Diagnostic, Site};
use crate::muted_guard::{LiveGuard, SourceIo};
use admac_muted_plan::{Binding, Fault};
use apple_audio_transport_ro::{
    native::{Owner, receive_until},
    read::{ReadIo, Register},
};
use dross_abi::{sio_admac_deny as abi, sys as nr};
use dross_rt::{Handle, sys};
pub struct Raw {
    peer_queue: Option<Handle>,
    last_error: u64,
    deny: Handle,
    _capsule: Handle,
    ro: Owner,
}
pub type Native = LiveGuard<Raw>;
impl LiveGuard<Raw> {
    pub fn open(
        deny_capsule: Handle,
        ro_capsule: Handle,
        boot: u64,
        source: [u8; 32],
        deadline: u64,
    ) -> Result<Self, Fault> {
        Self::open_diagnosed(
            deny_capsule,
            ro_capsule,
            boot,
            source,
            deadline,
            &mut Diagnostic::default(),
        )
    }
    pub fn open_diagnosed(
        deny_capsule: Handle,
        ro_capsule: Handle,
        boot: u64,
        source: [u8; 32],
        deadline: u64,
        diagnostic: &mut Diagnostic,
    ) -> Result<Self, Fault> {
        diagnostic.site = Site::DenyDescriptor;
        let d = receive_until(deny_capsule, deadline).map_err(receive_fault)?;

        diagnostic.site = Site::DenyMetadata;
        // Validate exact capsule bytes independently of permissive Bootstrap.
        if d.value("profile") != Some("j413-sio-sid2-deny-v1")
            || d.value_u64("chip") != Some(33042)
            || d.value("board") != Some("apple,j413")
            || d.value_u64("version") != Some(1)
            || d.handles.len() != 1
            || d.handles[0].0 != "deny"
            || d.values.len() != 4
        {
            return Err(Fault::Binding);
        }
        let deny = d.handles[0].1;
        let mut info = [0; 6];
        diagnostic.site = Site::DenyInfo;
        sys::raw(
            nr::OBJECT_INFO,
            [deny.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .map_err(|e| {
            diagnostic.call_error = e as u64;
            Fault::Io
        })?;
        let rw = (dross_abi::rights::READ | dross_abi::rights::WRITE) as u64;
        if info
            != [
                8,
                rw | dross_abi::rights::TRANSFER as u64,
                1,
                12,
                0,
                abi::SCOPE,
            ]
        {
            return Err(Fault::Binding);
        }
        diagnostic.site = Site::RoDescriptor;
        let descriptor = receive_until(ro_capsule, deadline).map_err(receive_fault)?;
        diagnostic.site = Site::RoOpen;
        let ro = Owner::open(descriptor).map_err(|_| Fault::Binding)?;
        let s = crate::muted_deny::run(deny.0, deadline, diagnostic, &mut DenyCalls)?;
        let epoch = s.epoch;
        diagnostic.site = Site::OpenComplete;
        let mut owner = Self::new(
            Raw {
                peer_queue: None,
                last_error: 0,
                deny,
                _capsule: deny_capsule,
                ro,
            },
            s.before,
            Binding {
                boot,
                deny_epoch: epoch,
                pmgr_session: 1,
                kernel_source: source,
                pmgr_source: source,
            },
            sys::clock(),
        );
        owner.diagnostic = *diagnostic;
        Ok(owner)
    }
    pub fn arm_channel(
        &mut self,
        channel: Handle,
        session: u64,
        deadline: u64,
    ) -> Result<(), Fault> {
        self.diagnostic.site = Site::ArmChannel;
        crate::client::check_channel(channel).map_err(|_| Fault::Binding)?;
        self.diagnostic.site = Site::ArmQueue;
        let q = sys::event_queue_create(2).map_err(|_| Fault::Io)?;
        self.io.peer_queue = Some(q);
        self.diagnostic.site = Site::ArmSubscribe;
        sys::object_subscribe(
            q,
            channel,
            dross_abi::event::PEER_CLOSED | dross_abi::event::READABLE,
            1,
        )
        .map_err(|_| Fault::Io)?;
        self.diagnostic.site = Site::ArmDeadline;
        self.arm(session, deadline)
    }
}
impl SourceIo for Raw {
    fn now(&mut self) -> Result<u64, Fault> {
        Ok(sys::clock())
    }
    fn peer_live(&mut self) -> Result<(), Fault> {
        if let Some(q) = self.peer_queue {
            let mut events = [dross_abi::event::Event::default(); 2];
            match sys::event_wait(q, &[], &mut events, 0) {
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
                _ => return Err(Fault::Closed),
            }
        }
        Ok(())
    }
    fn call_error(&self) -> u64 {
        self.last_error
    }
    fn snapshot(&mut self, epoch: u64) -> Result<abi::Snapshot, Fault> {
        self.last_error = 0;
        sys::sio_admac_deny_query(self.deny, epoch).map_err(|e| {
            self.last_error = e as u64;
            Fault::Guard
        })
    }
    fn load(&mut self, page: u16, offset: u16) -> Result<u32, Fault> {
        let value = self
            .ro
            .load(Register::word(page, offset))
            .map_err(|_| Fault::Io)?;
        u32::try_from(value).map_err(|_| Fault::State)
    }
}

fn receive_fault(e: dross_rt::Error) -> Fault {
    match e {
        dross_rt::Error::TimedOut => Fault::Deadline,
        _ => Fault::Io,
    }
}

struct DenyCalls;
impl crate::muted_deny::Ops for DenyCalls {
    fn clock(&mut self) -> u64 {
        sys::clock()
    }
    fn claim(&mut self, h: u32) -> Result<u64, dross_rt::Error> {
        sys::sio_admac_deny_claim(Handle(h))
    }
    fn info(&mut self, h: u32) -> Result<[u64; 6], dross_rt::Error> {
        let mut i = [0; 6];
        sys::raw(
            nr::OBJECT_INFO,
            [h as u64, i.as_mut_ptr() as u64, 0, 0, 0, 0],
        )?;
        Ok(i)
    }
    fn advance(&mut self, h: u32, e: u64) -> Result<u64, dross_rt::Error> {
        sys::sio_admac_deny_advance(Handle(h), e)
    }
    fn query(&mut self, h: u32, e: u64) -> Result<abi::Snapshot, dross_rt::Error> {
        sys::sio_admac_deny_query(Handle(h), e)
    }
}

impl LiveGuard<Raw> {
    pub(crate) fn kernel_enroll(
        &mut self,
        pmgr: Handle,
        route: Handle,
        deadline: u64,
    ) -> Result<crate::guard_reply::Enrollment, Fault> {
        use dross_abi::sio_admac_guard as g;
        let request = g::Request {
            op: g::ENROLL,
            deny: self.io.deny.0,
            pmgr: pmgr.0,
            route: route.0,
            deny_epoch: self.binding.deny_epoch,
            deadline,
            epoch: 0,
        };
        let before = sys::clock();
        let reply = kernel_call(request)?;
        let now = sys::clock();
        crate::guard_reply::Enrollment::checked(request, reply, before, now)
    }
    pub(crate) fn kernel_capture_pair(
        &mut self,
        mut enrollment: crate::guard_reply::Enrollment,
    ) -> Result<(), Fault> {
        for _ in 0..2 {
            let before = sys::clock();
            let reply = kernel_call(enrollment.request)?;
            let now = sys::clock();
            enrollment.capture(&reply, before, now, &self.before)?;
            dross_rt::println!(
                "admac-guard: epoch={} generation={} floor={} deadline={} watermark={}..{}..{} loads={} root_bytes={}; zero stores, no publication",
                reply.epoch,
                reply.generation,
                reply.floor,
                reply.deadline,
                reply.previous_end,
                reply.started,
                reply.finished,
                reply.loads,
                reply.root_bytes
            );
        }
        Ok(())
    }
}
fn kernel_call(
    r: dross_abi::sio_admac_guard::Request,
) -> Result<dross_abi::sio_admac_guard::Reply, Fault> {
    use dross_abi::sio_admac_guard as g;
    let input = r.encode();
    let mut output = [0; g::Reply::BYTES];
    sys::raw(
        nr::SIO_ADMAC_GUARD,
        [
            input.as_ptr() as u64,
            input.len() as u64,
            output.as_mut_ptr() as u64,
            output.len() as u64,
            0,
            0,
        ],
    )
    .map_err(|e| {
        dross_rt::println!(
            "admac-guard: op={} failed errno={}; retained, no publication",
            r.op,
            e as i64
        );
        Fault::Guard
    })?;
    g::Reply::decode(&output).ok_or(Fault::Guard)
}
