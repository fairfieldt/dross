//! Resource rollback shared by receiver setup and final release. No syscall is
//! implicit in Drop: a failed cleanup retains its remaining capabilities.

pub(crate) struct Resources<H> {
    pub target: Option<H>,
    pub notification: Option<H>,
    pub irq: Option<H>,
    pub programmed: bool,
    pub pinned: bool,
}

pub(crate) trait Cleanup<H> {
    fn quiesce(&mut self) -> bool;
    fn restore(&mut self) -> bool;
    fn close(&mut self, handle: H) -> bool;
    fn reclaim(&mut self, handle: H) -> bool;
}

pub(crate) trait Start<H> {
    type Error;
    type Worker;
    fn notification(&mut self) -> Result<H, Self::Error>;
    fn irq(&mut self, notification: H) -> Result<H, Self::Error>;
    fn worker(&mut self, notification: H, irq: H) -> Result<Self::Worker, Self::Error>;
}

pub(crate) fn start<H: Copy, S: Start<H>>(
    resources: &mut Resources<H>,
    ops: &mut S,
) -> Result<(H, H, S::Worker), S::Error> {
    let notification = ops.notification()?;
    resources.notification = Some(notification);
    let irq = ops.irq(notification)?;
    resources.irq = Some(irq);
    let worker = ops.worker(notification, irq)?;
    Ok((notification, irq, worker))
}

impl<H: Copy> Resources<H> {
    pub fn cleanup(&mut self, ops: &mut impl Cleanup<H>) -> bool {
        if self.programmed && !ops.quiesce() {
            return false;
        }
        if let Some(irq) = self.irq {
            if !ops.close(irq) {
                return false;
            }
            self.irq = None;
        }
        if self.programmed {
            if !ops.restore() {
                return false;
            }
            self.programmed = false;
        }
        if let Some(notification) = self.notification {
            if !ops.close(notification) {
                return false;
            }
            self.notification = None;
        }
        if let Some(target) = self.target {
            if self.pinned {
                if !ops.reclaim(target) {
                    return false;
                }
                self.pinned = false;
            }
            if !ops.close(target) {
                return false;
            }
            self.target = None;
        }
        true
    }
}

/// The caller holds its client-table lock before entering, including the
/// status read. Route replacement cannot redirect an already sampled event.
pub(crate) fn dispatch<H: Copy, const N: usize>(
    clients: &[Option<(H, u64)>; N],
    read: impl FnOnce() -> u32,
    clear: impl FnOnce(u32),
    mut signal: impl FnMut(H, u64),
) {
    let status = read();
    clear(status);
    for (index, client) in clients.iter().enumerate() {
        if status & (1 << index) != 0 {
            if let Some((target, bits)) = client {
                signal(*target, *bits);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, mpsc};
    use std::vec::Vec;
    use std::time::Duration;

    const TARGET: u8 = 1;
    const NOTIFICATION: u8 = 2;
    const IRQ: u8 = 3;
    struct Fake {
        fail: Option<&'static str>,
        calls: Vec<&'static str>,
        quiescent: bool,
        restored: bool,
        irq_live: bool,
        pinned: bool,
    }
    impl Fake {
        fn new(fail: Option<&'static str>, irq_live: bool) -> Self {
            Self {
                fail,
                calls: Vec::new(),
                quiescent: false,
                restored: false,
                irq_live,
                pinned: true,
            }
        }
        fn step(&mut self, name: &'static str) -> bool {
            self.calls.push(name);
            self.fail != Some(name)
        }
    }
    impl Start<u8> for Fake {
        type Error = ();
        type Worker = ();
        fn notification(&mut self) -> Result<u8, ()> {
            self.step("notification").then_some(NOTIFICATION).ok_or(())
        }
        fn irq(&mut self, notification: u8) -> Result<u8, ()> {
            assert_eq!(notification, NOTIFICATION);
            if !self.step("bind") {
                return Err(());
            }
            self.irq_live = true;
            Ok(IRQ)
        }
        fn worker(&mut self, notification: u8, irq: u8) -> Result<(), ()> {
            assert_eq!((notification, irq), (NOTIFICATION, IRQ));
            self.step("worker").then_some(()).ok_or(())
        }
    }
    impl Cleanup<u8> for Fake {
        fn quiesce(&mut self) -> bool {
            self.quiescent = self.step("quiesce");
            self.quiescent
        }
        fn restore(&mut self) -> bool {
            assert!(self.quiescent && !self.irq_live);
            self.restored = self.step("restore");
            self.restored
        }
        fn close(&mut self, handle: u8) -> bool {
            let name = match handle {
                IRQ => "close irq",
                NOTIFICATION => "close notification",
                TARGET => {
                    assert!(!self.pinned);
                    "close target"
                }
                _ => unreachable!(),
            };
            if !self.step(name) {
                return false;
            }
            if handle == IRQ {
                self.irq_live = false;
            }
            true
        }
        fn reclaim(&mut self, handle: u8) -> bool {
            assert_eq!(handle, TARGET);
            assert!(self.quiescent && self.restored && !self.irq_live);
            if !self.step("reclaim") {
                return false;
            }
            self.pinned = false;
            true
        }
    }
    fn resources(complete: bool) -> Resources<u8> {
        Resources {
            target: Some(TARGET),
            notification: complete.then_some(NOTIFICATION),
            irq: complete.then_some(IRQ),
            programmed: true,
            pinned: true,
        }
    }

    #[test]
    fn every_partial_start_rolls_back_without_leaking_the_irq_or_target() {
        for fail in ["notification", "bind", "worker"] {
            let mut ops = Fake::new(Some(fail), false);
            let mut owned = resources(false);
            assert!(start(&mut owned, &mut ops).is_err());
            assert!(owned.cleanup(&mut ops));
            assert_eq!(
                (owned.target, owned.notification, owned.irq),
                (None, None, None)
            );
            assert!(!owned.programmed && !owned.pinned && !ops.irq_live);
            let restore = ops
                .calls
                .iter()
                .position(|call| *call == "restore")
                .unwrap();
            let reclaim = ops
                .calls
                .iter()
                .position(|call| *call == "reclaim")
                .unwrap();
            assert!(restore < reclaim);
            if fail == "worker" {
                assert!(
                    ops.calls
                        .iter()
                        .position(|call| *call == "close irq")
                        .unwrap()
                        < restore
                );
            }
        }
    }

    #[test]
    fn successful_start_keeps_resources_for_the_receiver() {
        let mut ops = Fake::new(None, false);
        let mut owned = resources(false);
        assert_eq!(start(&mut owned, &mut ops), Ok((NOTIFICATION, IRQ, ())));
        assert_eq!(ops.calls, ["notification", "bind", "worker"]);
        assert_eq!(
            (owned.target, owned.notification, owned.irq),
            (Some(TARGET), Some(NOTIFICATION), Some(IRQ))
        );
        assert!(owned.programmed && owned.pinned);
    }

    #[test]
    fn teardown_restores_registers_and_irq_before_reclaim() {
        let mut owned = resources(true);
        let mut ops = Fake::new(None, true);
        assert!(owned.cleanup(&mut ops));
        assert_eq!(
            ops.calls,
            [
                "quiesce",
                "close irq",
                "restore",
                "close notification",
                "reclaim",
                "close target"
            ]
        );
    }

    #[test]
    fn failed_quiescence_irq_close_or_register_restore_keeps_dma_pinned() {
        for fail in ["quiesce", "close irq", "restore", "close notification"] {
            let mut owned = resources(true);
            let mut ops = Fake::new(Some(fail), true);
            assert!(!owned.cleanup(&mut ops));
            assert!(owned.pinned && ops.pinned);
            assert_eq!(owned.target, Some(TARGET));
            assert!(!ops.calls.contains(&"reclaim"));
        }
    }

    #[test]
    fn failed_reclaim_keeps_the_target_and_does_not_close_it() {
        let mut owned = resources(true);
        let mut ops = Fake::new(Some("reclaim"), true);
        assert!(!owned.cleanup(&mut ops));
        assert_eq!(
            (owned.target, owned.notification, owned.irq),
            (Some(TARGET), None, None)
        );
        assert!(owned.pinned && ops.pinned);
        assert!(!ops.calls.contains(&"close target"));
    }

    #[test]
    fn close_failure_after_reclaim_does_not_reclaim_twice_on_retry() {
        let mut owned = resources(true);
        let mut ops = Fake::new(Some("close target"), true);
        assert!(!owned.cleanup(&mut ops));
        assert_eq!(owned.target, Some(TARGET));
        assert!(!owned.pinned);
        ops.fail = None;
        assert!(owned.cleanup(&mut ops));
        assert_eq!(
            ops.calls.iter().filter(|call| **call == "reclaim").count(),
            1
        );
    }

    #[test]
    fn dispatch_cannot_redirect_sampled_status_to_a_replacement_client() {
        // A second live vector keeps the shared receiver alive across reuse.
        let clients = Arc::new(Mutex::new([Some((1u8, 8u64)), Some((2, 16))]));
        let (sampled, wait_sampled) = mpsc::channel();
        let (resume, wait_resume) = mpsc::channel();
        let worker_clients = clients.clone();
        let worker = std::thread::spawn(move || {
            let held = worker_clients.lock().unwrap();
            let mut events = Vec::new();
            dispatch(
                &held,
                || {
                    sampled.send(()).unwrap();
                    wait_resume.recv_timeout(Duration::from_secs(5)).unwrap();
                    1
                },
                |status| assert_eq!(status, 1),
                |target, bits| events.push((target, bits)),
            );
            events
        });
        wait_sampled.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            clients.try_lock().is_err(),
            "replacement must wait for status dispatch"
        );
        resume.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), [(1, 8)]);
        let mut held = clients.lock().unwrap();
        held[0] = Some((3, 32));
        let mut events = Vec::new();
        dispatch(
            &held,
            || 1,
            |_| {},
            |target, bits| events.push((target, bits)),
        );
        assert_eq!(events, [(3, 32)]);
    }
}
