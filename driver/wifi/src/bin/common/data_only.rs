// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Data-only acceptance. Success requires both phases and factory closure.
pub const READY: &[u8] = b"wifi-datacheck ready\n";

pub fn valid_net_ready(bytes: &[u8], attachments: usize) -> bool {
    bytes == b"ready" && attachments == 0
}

pub trait Backend {
    type Factory;
    type Error;
    fn wait_net_ready(&mut self) -> Result<(), Self::Error>;
    fn open_factory(&mut self) -> Result<Self::Factory, Self::Error>;
    fn phase(&mut self, factory: &mut Self::Factory, phase: u8) -> Result<(), Self::Error>;
    fn barrier(&mut self, factory: &mut Self::Factory) -> Result<(), Self::Error>;
    fn ready(&mut self) -> Result<(), Self::Error>;
}

pub fn run<B: Backend>(backend: &mut B) -> Result<(), B::Error> {
    // Init starts the ordinary driver with native-check after spawning this
    // witness/netd. Waiting here, rather than in init, avoids a boot deadlock.
    backend.wait_net_ready()?;
    let mut factory = backend.open_factory()?;
    backend.phase(&mut factory, 0)?;
    backend.barrier(&mut factory)?;
    backend.phase(&mut factory, 1)?;
    // Closing the last factory lets native-only netd close OETH. Init requires
    // ordinary-driver exit0 as well as this independent data acknowledgement.
    drop(factory);
    backend.ready()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};
    struct Factory(Rc<Cell<u32>>);
    impl Drop for Factory {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    struct Fake {
        failure: Option<u8>,
        net_ready: bool,
        completed: u8,
        closed: Rc<Cell<u32>>,
        acknowledged: bool,
    }
    impl Fake {
        fn new(failure: Option<u8>) -> Self {
            Self { failure, net_ready: false, completed: 0, closed: Rc::new(Cell::new(0)), acknowledged: false }
        }
        fn step(&self, step: u8) -> Result<(), u8> {
            if self.failure == Some(step) { Err(step) } else { Ok(()) }
        }
    }
    impl Backend for Fake {
        type Factory = Factory;
        type Error = u8;
        fn wait_net_ready(&mut self) -> Result<(), u8> {
            self.step(0)?;
            self.net_ready = true;
            Ok(())
        }
        fn open_factory(&mut self) -> Result<Factory, u8> {
            assert!(self.net_ready, "factory must not be described before netd ready");
            self.step(1)?;
            Ok(Factory(self.closed.clone()))
        }
        fn phase(&mut self, _: &mut Factory, phase: u8) -> Result<(), u8> {
            assert_eq!(self.closed.get(), 0);
            assert_eq!(self.completed, if phase == 0 { 0 } else { 2 });
            self.step(if phase == 0 { 2 } else { 4 })?;
            self.completed += 1;
            Ok(())
        }
        fn barrier(&mut self, _: &mut Factory) -> Result<(), u8> {
            assert_eq!(self.completed, 1);
            self.step(3)?;
            self.completed += 1;
            Ok(())
        }
        fn ready(&mut self) -> Result<(), u8> {
            assert_eq!(self.completed, 3, "no acknowledgement after partial data");
            assert_eq!(self.closed.get(), 1, "sole factory closes before data ACK");
            self.step(5)?;
            self.acknowledged = true;
            Ok(())
        }
    }
    #[test]
    fn startup_message_is_exact_and_has_no_attached_authority() {
        assert!(valid_net_ready(b"ready", 0));
        for n in 0..5 {
            assert!(!valid_net_ready(&b"ready"[..n], 0));
        }
        for bytes in [b"ready\n".as_slice(), b"Ready", b"ready\0"] {
            assert!(!valid_net_ready(bytes, 0));
        }
        for count in [1, 64] {
            assert!(!valid_net_ready(b"ready", count));
        }
    }
    #[test]
    fn full_data_and_close_are_required_before_distinct_ack() {
        let mut fake = Fake::new(None);
        assert_eq!(run(&mut fake), Ok(()));
        assert!(fake.acknowledged);
        assert_eq!(fake.closed.get(), 1);
        assert_eq!(READY, b"wifi-datacheck ready\n");
    }
    #[test]
    fn every_failure_propagates_without_false_data_ack_or_factory_leak() {
        for failure in 0..6 {
            let mut fake = Fake::new(Some(failure));
            assert_eq!(run(&mut fake), Err(failure));
            assert!(!fake.acknowledged);
            assert_eq!(fake.closed.get(), u32::from(failure >= 2));
        }
    }
}
