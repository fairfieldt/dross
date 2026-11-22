//! Exclusive owner of a bounded, attended wake session. This is not an IPC
//! protocol. Platform operations must be trusted, serialized and bounded. No
//! hardware implementation is installed by default. A crashed owner cannot run
//! Drop: its platform must enforce cutoff and indicator lifetime independently.
use crate::wake::{Event, Policy, Role};
use dross_abi::Error;

/// `show` succeeds only after the indicator is visible and held against loss
/// of the display. `guard_until` must arrange an independent cutoff, including
/// owner death. Losing either guarantee must force cutoff. Neither may enable
/// capture. `verify_off` is a fresh, exclusive check of the entire backend,
/// including pending starts, model, inputs and buffers, not a stop ACK or just
/// a codec register snapshot. On failure keep the guard and indicator latched.
pub trait Platform {
    fn now(&self) -> u64;
    fn show(&mut self) -> bool;
    fn guard_until(&mut self, deadline: u64) -> bool;
    fn start(&mut self) -> bool;
    fn stop(&mut self);
    fn verify_off(&mut self) -> bool;
    fn force_cutoff(&mut self);
    /// Only after confirmed off; release this owner's hold, not other users'.
    fn release(&mut self);
}

pub struct Owner<P: Platform> {
    port: P,
    policy: Policy,
    session: Option<(u64, u64)>, // generation, hard listening deadline
}
impl<P: Platform> Owner<P> {
    /// Construct under the single platform owner. Platform holds left by a
    /// previous owner must not be released by construction or provider restart.
    pub fn new(port: P) -> Self {
        Self {
            port,
            policy: Policy::default(),
            session: None,
        }
    }

    /// A trusted caller supplies the endpoint role. The absolute deadline caps
    /// the entire session (including start), not merely the reply. No renewal.
    pub fn arm(&mut self, role: Role, deadline: u64) -> Result<u64, Error> {
        let g = self.policy.arm(role, self.port.now(), deadline)?;
        self.session = Some((g, deadline));
        // Also check the initial state rather than treating process creation
        // as evidence that a previous user's graph or route is off.
        if !self.port.show() || !self.port.verify_off() || !self.port.guard_until(deadline) {
            self.shutdown()?;
            return Err(Error::NotSupported);
        }
        if self.port.now() >= deadline {
            self.shutdown()?;
            return Err(Error::TimedOut);
        }
        if !self.port.start() {
            // even a failed start can have partial effects
            self.shutdown()?;
            return Err(Error::NotSupported);
        }
        if !self.policy.started(g, self.port.now()) {
            self.shutdown()?;
            return Err(Error::TimedOut);
        }
        Ok(g)
    }

    /// Run on timer and before both receipt and delivery. The independent
    /// cutoff still applies if userspace stalls or isn't scheduled at all.
    pub fn tick(&mut self) -> Result<(), Error> {
        if self
            .session
            .is_some_and(|(_, until)| self.port.now() >= until)
        {
            self.shutdown()?;
            return Err(Error::TimedOut);
        }
        Ok(())
    }
    pub fn keyword(&mut self, g: u64) -> Result<bool, Error> {
        let now = self.port.now();
        if self.session.is_some_and(|(_, until)| now >= until) {
            self.shutdown()?;
            return Err(Error::TimedOut);
        }
        Ok(self.policy.keyword(g, now))
    }
    pub fn take(&mut self, role: Role, g: u64) -> Result<Option<Event>, Error> {
        self.tick()?;
        self.policy.take(role, g)
    }
    /// Unconditional trusted teardown: expiry, opt-out, suspend, either peer
    /// disconnecting or backend loss. No consumer ACK. Retry after a failed
    /// cutoff; until verified the owner stays busy and cannot publish events.
    pub fn shutdown(&mut self) -> Result<(), Error> {
        let Some((g, _)) = self.session else {
            return Ok(());
        };
        self.policy.revoke();
        self.port.stop();
        if !self.port.verify_off() {
            self.port.force_cutoff();
            if !self.port.verify_off() {
                return Err(Error::Busy);
            }
        }
        assert!(self.policy.stopped(g));
        self.port.release();
        self.session = None;
        Ok(())
    }
}
impl<P: Platform> Drop for Owner<P> {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    #[derive(Default)]
    struct Fake {
        now: u64,
        log: Vec<&'static str>,
        fail: &'static str,
        on: bool,
        stuck: bool,
        delay: u64,
    }
    impl Platform for Fake {
        fn now(&self) -> u64 {
            self.now
        }
        fn show(&mut self) -> bool {
            self.log.push("show");
            self.fail != "show"
        }
        fn guard_until(&mut self, _: u64) -> bool {
            self.log.push("guard");
            self.fail != "guard"
        }
        fn start(&mut self) -> bool {
            self.log.push("start");
            self.on = true;
            self.now += self.delay;
            self.fail != "start"
        }
        fn stop(&mut self) {
            self.log.push("stop");
            if !self.stuck {
                self.on = false
            }
        }
        fn verify_off(&mut self) -> bool {
            self.log.push("read");
            !self.on
        }
        fn force_cutoff(&mut self) {
            self.log.push("cut");
            if self.fail != "cut" {
                self.on = false
            }
        }
        fn release(&mut self) {
            assert!(!self.on);
            self.log.push("release");
        }
    }
    #[test]
    fn authorized_order_and_partial_start_cleanup() {
        for fail in ["", "show", "guard", "start"] {
            let mut o = Owner::new(Fake {
                fail,
                ..Default::default()
            });
            assert_eq!(o.arm(Role::Events, 10), Err(Error::AccessDenied));
            assert!(o.port.log.is_empty());
            assert_eq!(o.arm(Role::Control, 10).is_ok(), fail.is_empty());
            o.shutdown().unwrap();
            let want: &[&str] = match fail {
                "show" => &["show", "stop", "read", "release"],
                "guard" => &["show", "read", "guard", "stop", "read", "release"],
                _ => &["show", "read", "guard", "start", "stop", "read", "release"],
            };
            assert_eq!(o.port.log, want);
        }
    }
    #[test]
    fn timed_out_queued_event_and_late_start() {
        for during in [false, true] {
            let mut o = Owner::new(Fake {
                delay: if during { 10 } else { 0 },
                ..Default::default()
            });
            let g = o.arm(Role::Control, 10);
            if during {
                assert_eq!(g, Err(Error::TimedOut))
            } else {
                let g = g.unwrap();
                assert_eq!(o.keyword(g), Ok(true));
                o.port.now = 10;
                assert_eq!(o.take(Role::Events, g), Err(Error::TimedOut));
                assert_eq!(o.keyword(g), Ok(false));
            }
            assert!(!o.port.on);
            assert_eq!(o.port.log.last(), Some(&"release"));
        }
    }
    #[test]
    fn cutoff_must_be_verified_before_release_or_rearm() {
        let mut o = Owner::new(Fake {
            stuck: true,
            fail: "cut",
            ..Default::default()
        });
        let g = o.arm(Role::Control, 10).unwrap();
        assert_eq!(o.keyword(g), Ok(true));
        assert_eq!(o.shutdown(), Err(Error::Busy));
        assert_eq!(o.take(Role::Events, g), Err(Error::AccessDenied));
        assert_eq!(o.keyword(g), Ok(false));
        assert_eq!(o.arm(Role::Control, 10), Err(Error::Busy));
        assert!(o.port.log.ends_with(&["stop", "read", "cut", "read"]));
        assert!(!o.port.log.contains(&"release"));
        o.port.fail = "";
        o.shutdown().unwrap();
        assert!(o.port.log.ends_with(&["cut", "read", "release"]));
        let next = o.arm(Role::Control, 10).unwrap();
        assert_ne!(next, g);
        assert_eq!(o.keyword(g), Ok(false));
    }
    #[test]
    fn previous_owner_active_is_not_a_start_permission() {
        let mut o = Owner::new(Fake {
            on: true,
            ..Default::default()
        });
        assert!(o.arm(Role::Control, 10).is_err());
        assert!(!o.port.log.contains(&"start"));
        assert!(!o.port.on);
    }
}
