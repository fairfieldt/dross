// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Data gates around one external coordinator; this witness sends no WIP1.
pub const BEFORE_READY: &[u8] = b"wifi-system-datacheck phase0 ready\n";
pub const COORDINATOR_READY: &[u8] = b"system-pmcheck ready\n";
pub const READY: &[u8] = b"wifi-system-datacheck ready\n";
pub const CYCLE_TIMEOUT_MS: u64 = 240_000;

pub fn valid_gate(bytes: &[u8], attachments: usize, expected: &[u8]) -> bool {
    attachments == 0 && bytes == expected
}

pub trait Backend {
    type Factory;
    type Error;
    fn wait_net_ready(&mut self) -> Result<(), Self::Error>;
    fn open_factory(&mut self) -> Result<Self::Factory, Self::Error>;
    fn phase(&mut self, factory: &mut Self::Factory, phase: u8) -> Result<(), Self::Error>;
    fn barrier(&mut self, factory: &mut Self::Factory) -> Result<(), Self::Error>;
    fn before_ready(&mut self) -> Result<(), Self::Error>;
    fn wait_coordinator(&mut self) -> Result<(), Self::Error>;
    fn ready(&mut self) -> Result<(), Self::Error>;
}

pub fn run<B: Backend>(backend: &mut B) -> Result<B::Factory, B::Error> {
    backend.wait_net_ready()?;
    let mut factory = backend.open_factory()?;
    backend.phase(&mut factory, 0)?;
    backend.barrier(&mut factory)?;
    backend.before_ready()?;
    backend.wait_coordinator()?;
    backend.phase(&mut factory, 1)?;
    backend.ready()?;
    // Native-only netd must keep the original OETH peer alive after proof.
    Ok(factory)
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
        next: u8,
        closed: Rc<Cell<u32>>,
        ack: bool,
    }
    impl Fake {
        fn new(failure: Option<u8>) -> Self {
            Self { failure, next: 0, closed: Rc::new(Cell::new(0)), ack: false }
        }
        fn step(&mut self, expected: u8) -> Result<(), u8> {
            assert_eq!(self.next, expected, "data must not pass an unmet coordinator/startup gate");
            assert_eq!(self.closed.get(), 0, "original factory must survive the complete graph");
            if self.failure == Some(expected) {
                return Err(expected);
            }
            self.next += 1;
            Ok(())
        }
    }
    impl Backend for Fake {
        type Factory = Factory;
        type Error = u8;
        fn wait_net_ready(&mut self) -> Result<(), u8> {
            self.step(0)
        }
        fn open_factory(&mut self) -> Result<Factory, u8> {
            self.step(1)?;
            Ok(Factory(self.closed.clone()))
        }
        fn phase(&mut self, _: &mut Factory, phase: u8) -> Result<(), u8> {
            self.step(if phase == 0 { 2 } else { 6 })
        }
        fn barrier(&mut self, _: &mut Factory) -> Result<(), u8> {
            self.step(3)
        }
        fn before_ready(&mut self) -> Result<(), u8> {
            self.step(4)
        }
        fn wait_coordinator(&mut self) -> Result<(), u8> {
            self.step(5)
        }
        fn ready(&mut self) -> Result<(), u8> {
            self.step(7)?;
            self.ack = true;
            Ok(())
        }
    }
    #[test]
    fn full_graph_gate_precedes_post_data_and_factory_is_retained() {
        let mut fake = Fake::new(None);
        let factory = run(&mut fake).unwrap();
        assert!(fake.ack);
        assert_eq!(fake.closed.get(), 0);
        drop(factory);
        assert_eq!(fake.closed.get(), 1);
    }
    #[test]
    fn each_failure_stops_without_false_final_ack() {
        for failure in 0..8 {
            let mut fake = Fake::new(Some(failure));
            assert!(matches!(run(&mut fake),Err(value) if value==failure));
            assert!(!fake.ack);
            assert_eq!(fake.closed.get(), u32::from(failure >= 2));
        }
    }
    #[test]
    fn only_exact_full_ready_with_no_authority_is_accepted() {
        assert!(valid_gate(COORDINATOR_READY, 0, COORDINATOR_READY));
        for n in 0..COORDINATOR_READY.len() {
            assert!(!valid_gate(&COORDINATOR_READY[..n], 0, COORDINATOR_READY));
        }
        for wrong in [b"system-pmcheck no-sleep-restored\n".as_slice(), b"system-pmcheck validated\n", b"ready"] {
            assert!(!valid_gate(wrong, 0, COORDINATOR_READY));
        }
        for count in [1, 64] {
            assert!(!valid_gate(COORDINATOR_READY, count, COORDINATOR_READY));
        }
        assert!(valid_gate(b"ready", 0, b"ready"));
        assert!(!valid_gate(b"ready\n", 0, b"ready"));
    }
}
