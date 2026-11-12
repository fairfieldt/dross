// SPDX-License-Identifier: GPL-2.0-only
//! Trusted native owner only: kernel status plus independent fresh RO loads.
//! QUERY is used for exact owner/epoch/closure, never hardware freshness.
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
        let d = receive_until(deny_capsule, deadline).map_err(receive_fault)?;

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
        sys::raw(
            nr::OBJECT_INFO,
            [deny.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .map_err(|_| Fault::Io)?;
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
        let ro = Owner::open(receive_until(ro_capsule, deadline).map_err(receive_fault)?)
            .map_err(|_| Fault::Binding)?;
        if sys::clock() >= deadline {
            return Err(Fault::Deadline);
        }
        let epoch = sys::sio_admac_deny_claim(deny).map_err(|_| Fault::Binding)?;
        if epoch != 1 {
            return Err(Fault::Binding);
        }
        sys::raw(
            nr::OBJECT_INFO,
            [deny.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .map_err(|_| Fault::Io)?;
        if info != [8, rw, 1, 12, 0, abi::SCOPE] {
            return Err(Fault::Binding);
        }
        if sys::clock() >= deadline {
            return Err(Fault::Deadline);
        }
        let mut final_snapshot = None;
        for _ in 0..4096 {
            if sys::clock() >= deadline {
                return Err(Fault::Deadline);
            }
            let phase = sys::sio_admac_deny_advance(deny, epoch).map_err(|_| Fault::Guard)?;
            if phase == abi::PHASE_DENY_RETAINED {
                let s = sys::sio_admac_deny_query(deny, epoch).map_err(|_| Fault::Guard)?;
                if s.phase != 11 || s.error != 0 || s.irq_seen != 0 || s.epoch != epoch {
                    return Err(Fault::Guard);
                }
                apple_sio_admac_deny_probe::audit(&s.before, &s.observed)
                    .map_err(|_| Fault::Guard)?;
                final_snapshot = Some(s);
                break;
            }
            if phase >= abi::PHASE_FAULT_RETAINED {
                return Err(Fault::Guard);
            }
        }
        let s = final_snapshot.ok_or(Fault::Polls)?;
        Ok(Self::new(
            Raw {
                peer_queue: None,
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
        ))
    }
    pub fn arm_channel(
        &mut self,
        channel: Handle,
        session: u64,
        deadline: u64,
    ) -> Result<(), Fault> {
        crate::client::check_channel(channel).map_err(|_| Fault::Binding)?;
        let q = sys::event_queue_create(2).map_err(|_| Fault::Io)?;
        self.io.peer_queue = Some(q);
        sys::object_subscribe(
            q,
            channel,
            dross_abi::event::PEER_CLOSED | dross_abi::event::READABLE,
            1,
        )
        .map_err(|_| Fault::Io)?;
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
    fn snapshot(&mut self, epoch: u64) -> Result<abi::Snapshot, Fault> {
        sys::sio_admac_deny_query(self.deny, epoch).map_err(|_| Fault::Guard)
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
