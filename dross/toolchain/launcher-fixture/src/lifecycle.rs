//! Acceptance-only private observer/stop proofs. No product protocol changes,
//! device execution or implicit stop on Drop. Native code supplies actual RPC
//! replies and Process wait results; synthetic values occur only in unit tests.
use core::mem::ManuallyDrop;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Observer,
    Unproved,
    Order,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Launcher,
    Assets,
}
pub struct Proof {
    role: Role,
}
pub struct Held<T> {
    role: Role,
    value: ManuallyDrop<T>,
}
impl<T> Held<T> {
    pub fn new(role: Role, value: T) -> Self {
        Self {
            role,
            value: ManuallyDrop::new(value),
        }
    }
    pub fn get(&self) -> &T {
        &self.value
    }
    pub fn release(self, proof: Proof) -> Result<T, Self> {
        if proof.role != self.role {
            return Err(self);
        }
        Ok(ManuallyDrop::into_inner(self.value))
    }
}

#[derive(Default)]
pub struct Gate {
    phase: u8,
}
impl Gate {
    fn checked(
        &mut self,
        role: Role,
        reply: &[u8],
        handles: usize,
        exit: Option<i64>,
    ) -> Result<Proof, Error> {
        let phase = match role {
            Role::Launcher => 0,
            Role::Assets => 1,
        };
        if self.phase != phase {
            return Err(Error::Order);
        }
        if handles != 0 || reply != 0i64.to_le_bytes() || exit != Some(0) {
            return Err(Error::Unproved);
        }
        self.phase += 1;
        Ok(Proof { role })
    }
    pub fn launcher(
        &mut self,
        reply: &[u8],
        handles: usize,
        exit: Option<i64>,
    ) -> Result<Proof, Error> {
        self.checked(Role::Launcher, reply, handles, exit)
    }
    pub fn assets_allowed(&self) -> Result<(), Error> {
        if self.phase == 1 {
            Ok(())
        } else {
            Err(Error::Order)
        }
    }
    pub fn assets(
        &mut self,
        reply: &[u8],
        handles: usize,
        exit: Option<i64>,
    ) -> Result<Proof, Error> {
        self.checked(Role::Assets, reply, handles, exit)
    }
    pub fn complete(&self) -> bool {
        self.phase == 2
    }
}

#[derive(Default)]
pub struct Observations {
    last: u32,
    visible: u32,
    last_visible: Option<u64>,
}
impl Observations {
    /// Existing Quake32B observer record, emitted after real GPU completion and
    /// the previous window FrameDone. No snapshot request/Memory is accepted.
    pub fn note(&mut self, bytes: &[u8], handles: usize, now: u64) -> Result<bool, Error> {
        if bytes.len() != 32 || handles != 0 {
            return Err(Error::Observer);
        }
        let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let (frame, width, height, world, visible) =
            (word(0), word(4), word(8), word(12), word(16));
        if frame <= self.last
            || !(1..=4096).contains(&width)
            || !(1..=4096).contains(&height)
            || world > 1
            || visible > 1
            || visible == 1 && world != 1
        {
            return Err(Error::Observer);
        }
        self.last = frame;
        let visible = world == 1 && visible == 1;
        self.visible = self
            .visible
            .checked_add(u32::from(visible))
            .ok_or(Error::Observer)?;
        if visible {
            self.last_visible = Some(now);
        }
        Ok(visible)
    }
    pub fn last(&self) -> u32 {
        self.last
    }
    pub fn visible(&self) -> u32 {
        self.visible
    }
    /// Functional progress near the end of the observation window, rather than
    /// two early frames followed by an idle/stalled endpoint. Not an FPS gate.
    pub fn continued(&self, now: u64) -> bool {
        self.visible >= 2
            && self
                .last_visible
                .and_then(|last| now.checked_sub(last))
                .is_some_and(|age| age <= 5_000_000_000)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{cell::Cell, rc::Rc};
    struct Lease(Rc<Cell<u32>>);
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    #[test]
    fn ack_without_normal_exit_or_normal_exit_without_ack_never_authorizes_assets() {
        for (reply, handles, exit) in [
            (&0i64.to_le_bytes()[..], 0, None),
            (&0i64.to_le_bytes()[..], 0, Some(1)),
            (&0i64.to_le_bytes()[..], 1, Some(0)),
            (&(-16i64).to_le_bytes()[..], 0, Some(0)),
            (&[][..], 0, Some(0)),
        ] {
            let mut gate = Gate::default();
            assert!(gate.launcher(reply, handles, exit).is_err());
            assert!(gate.assets_allowed().is_err());
            assert!(!gate.complete());
        }
    }
    #[test]
    fn assets_stop_and_completion_require_ordered_independent_proofs() {
        let mut gate = Gate::default();
        let zero = 0i64.to_le_bytes();
        assert!(gate.assets(&zero, 0, Some(0)).is_err());
        gate.launcher(&zero, 0, Some(0)).unwrap();
        assert!(gate.assets_allowed().is_ok());
        assert!(gate.launcher(&zero, 0, Some(0)).is_err());
        assert!(gate.assets(&zero, 0, None).is_err());
        assert!(!gate.complete());
        gate.assets(&zero, 0, Some(0)).unwrap();
        assert!(gate.complete());
    }
    #[test]
    fn implicit_drop_of_unproved_actor_does_not_close_control_or_process() {
        let count = Rc::new(Cell::new(0));
        drop(Held::new(Role::Launcher, Lease(count.clone())));
        assert_eq!(count.get(), 0);
    }
    #[test]
    fn one_actor_proof_cannot_release_another_actors_custody() {
        let count = Rc::new(Cell::new(0));
        let mut gate = Gate::default();
        let proof = gate.launcher(&0i64.to_le_bytes(), 0, Some(0)).unwrap();
        let held = Held::new(Role::Assets, Lease(count.clone()));
        let held = match held.release(proof) {
            Err(held) => held,
            Ok(_) => panic!("cross-role release"),
        };
        assert_eq!(count.get(), 0);
        let proof = gate.assets(&0i64.to_le_bytes(), 0, Some(0)).unwrap();
        drop(match held.release(proof) {
            Ok(value) => value,
            Err(_) => panic!("valid release"),
        });
        assert_eq!(count.get(), 1);
    }
    fn report(frame: u32, world: u32, visible: u32) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (at, value) in [(0, frame), (4, 640), (8, 400), (12, world), (16, visible)] {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
    #[test]
    fn genuine_visible_world_progress_requires_valid_monotonic_records() {
        let mut o = Observations::default();
        assert_eq!(o.note(&report(1, 0, 0), 0, 0), Ok(false));
        assert_eq!(o.note(&report(2, 1, 1), 0, 1), Ok(true));
        assert_eq!((o.last(), o.visible()), (2, 1));
        assert!(o.note(&report(2, 1, 1), 0, 2).is_err());
        assert!(o.note(&report(1, 1, 1), 0, 2).is_err());
        assert!(o.note(&report(3, 0, 1), 0, 2).is_err());
        assert!(o.note(&report(3, 1, 1), 1, 2).is_err());
        assert!(o.note(&[0; 31], 0, 2).is_err());
    }
    #[test]
    fn early_frames_and_idle_endpoint_do_not_prove_a_continuing_world() {
        let mut o = Observations::default();
        o.note(&report(1, 1, 1), 0, 1).unwrap();
        o.note(&report(2, 1, 1), 0, 2).unwrap();
        assert!(!o.continued(15_000_000_001));
        o.note(&report(3, 1, 1), 0, 14_000_000_000).unwrap();
        assert!(o.continued(15_000_000_001));
        assert!(!o.continued(0));
    }
}
