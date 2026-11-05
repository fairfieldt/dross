//! Completed control-STALL recovery. A timeout is not a completed STALL.
//! Linux xhci-ring.c finish_td resets the host endpoint and skips the failed
//! TD; it does not clear a control endpoint's device-side protocol stall.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub slot: u8,
    pub setup: u64,
    pub data: Option<u64>,
    pub status: u64,
}

impl Transfer {
    /// Accept only this TD, on this slot's default control endpoint. In
    /// particular, an unrelated endpoint error must not complete this call.
    pub fn matches(self, event: &[u32; 4]) -> bool {
        let address = event[0] as u64 | (event[1] as u64) << 32;
        event[3] >> 10 & 63 == 32
            && (event[3] >> 24) as u8 == self.slot
            && event[3] >> 16 & 31 == 1
            && (address == self.setup || self.data == Some(address) || address == self.status)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pending,
    Complete(Option<u32>),
    Error(u8),
}
pub struct Progress {
    length: u32,
    residue: u32,
}
impl Progress {
    pub fn new(length: u32) -> Self {
        Self { length, residue: 0 }
    }
    /// IN Data Stage TRBs set ISP so a short packet's residual is observable.
    /// A short event is never completion: the Status stage must finish too.
    pub fn observe(&mut self, td: Transfer, event: &[u32; 4]) -> Option<Outcome> {
        if !td.matches(event) {
            return None;
        }
        let address = event[0] as u64 | (event[1] as u64) << 32;
        let code = (event[2] >> 24) as u8;
        if code == 1 && address == td.status {
            return Some(Outcome::Complete(self.length.checked_sub(self.residue)));
        }
        if code == 13 && td.data == Some(address) {
            self.residue = event[2] & 0x00ff_ffff;
            return Some(Outcome::Pending);
        }
        Some(Outcome::Error(code))
    }
}

pub trait Host {
    fn state(&self) -> u8;
    fn dequeue(&self) -> u64;
    /// Both command waits share the caller's original deadline.
    fn reset(&mut self) -> Option<u8>;
    fn set_dequeue(&mut self, dequeue: u64) -> Option<u8>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Target,
    Halted,
    Reset,
    Stopped,
    Dequeue,
    Readback,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub stage: Stage,
    pub state: u8,
    pub completion: Option<u8>,
}

/// Call only after consuming an exactly matched STALL completion. The new
/// dequeue is the retained ring's current producer/DCS, past that whole TD.
/// Success licenses another SETUP, not a successful result for the failed one.
pub fn recover_stall(host: &mut impl Host, producer: u64) -> Result<(), Failure> {
    let fail = |stage, state, completion| Failure {
        stage,
        state,
        completion,
    };
    if producer & 0xe != 0 || producer & !0xf == 0 {
        return Err(fail(Stage::Target, host.state(), None));
    }
    if host.state() != 2 {
        return Err(fail(Stage::Halted, host.state(), None));
    }
    let completion = host.reset();
    if completion != Some(1) {
        return Err(fail(Stage::Reset, host.state(), completion));
    }
    if host.state() != 3 {
        return Err(fail(Stage::Stopped, host.state(), completion));
    }
    let completion = host.set_dequeue(producer);
    if completion != Some(1) {
        return Err(fail(Stage::Dequeue, host.state(), completion));
    }
    // As in Linux xhci_handle_cmd_set_deq, check the output-context address.
    // DCS is supplied by the command; it is not an address bit.
    if host.state() != 3 || host.dequeue() & !0xf != producer & !0xf {
        return Err(fail(Stage::Readback, host.state(), completion));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use alloc::vec::Vec;
    fn event(slot: u8, dci: u8, address: u64, completion: u8) -> [u32; 4] {
        [
            address as u32,
            (address >> 32) as u32,
            (completion as u32) << 24,
            32 << 10 | (dci as u32) << 16 | (slot as u32) << 24,
        ]
    }
    #[test]
    fn completion_identity_requires_slot_endpoint_and_current_td() {
        let td = Transfer {
            slot: 2,
            setup: 0x1000,
            data: Some(0x1010),
            status: 0x1020,
        };
        for address in [td.setup, td.data.unwrap(), td.status] {
            assert!(td.matches(&event(2, 1, address, 6)));
            assert!(!td.matches(&event(3, 1, address, 6)));
            assert!(!td.matches(&event(2, 3, address, 6)));
        }
        assert!(!td.matches(&event(2, 1, 0x0ff0, 6)));
        assert!(!td.matches(&event(2, 1, 0x1030, 1)));
        let mut command = event(2, 1, td.setup, 1);
        command[3] ^= (32 ^ 33) << 10;
        assert!(!td.matches(&command));
        assert!(!Transfer { data: None, ..td }.matches(&event(2, 1, 0x1010, 6)));
    }
    #[test]
    fn short_data_requires_status_and_cannot_prove_full_length() {
        let td = Transfer {
            slot: 2,
            setup: 0x1000,
            data: Some(0x1010),
            status: 0x1020,
        };
        let mut p = Progress::new(18);
        let mut short = event(2, 1, 0x1010, 13);
        short[2] |= 2;
        assert_eq!(p.observe(td, &short), Some(Outcome::Pending));
        assert_eq!(p.observe(td, &event(3, 1, 0x1020, 1)), None);
        assert_eq!(
            p.observe(td, &event(2, 1, 0x1020, 1)),
            Some(Outcome::Complete(Some(16)))
        );
        for residue in [0, 18, 19] {
            let mut p = Progress::new(18);
            short[2] = 13 << 24 | residue;
            assert_eq!(p.observe(td, &short), Some(Outcome::Pending));
            assert_eq!(
                p.observe(td, &event(2, 1, 0x1020, 1)),
                Some(Outcome::Complete(18u32.checked_sub(residue)))
            );
        }
    }
    #[test]
    fn success_or_short_on_wrong_stage_cannot_complete_control() {
        let td = Transfer {
            slot: 2,
            setup: 0x1000,
            data: Some(0x1010),
            status: 0x1020,
        };
        let mut p = Progress::new(2);
        assert_eq!(
            p.observe(td, &event(2, 1, 0x1000, 6)),
            Some(Outcome::Error(6))
        );
        assert_eq!(
            p.observe(td, &event(2, 1, 0x1010, 1)),
            Some(Outcome::Error(1))
        );
        assert_eq!(
            p.observe(td, &event(2, 1, 0x1020, 13)),
            Some(Outcome::Error(13))
        );
        assert_eq!(
            p.observe(td, &event(2, 1, 0x1020, 1)),
            Some(Outcome::Complete(Some(2)))
        );
    }
    struct Fake {
        state: u8,
        dequeue: u64,
        reset: Option<u8>,
        set: Option<u8>,
        reset_state: u8,
        set_state: u8,
        wrong_readback: bool,
        calls: Vec<u64>,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                state: 2,
                dequeue: 0x1010,
                reset: Some(1),
                set: Some(1),
                reset_state: 3,
                set_state: 3,
                wrong_readback: false,
                calls: Vec::new(),
            }
        }
    }
    impl Host for Fake {
        fn state(&self) -> u8 {
            self.state
        }
        fn dequeue(&self) -> u64 {
            self.dequeue
        }
        fn reset(&mut self) -> Option<u8> {
            self.calls.push(0);
            self.state = self.reset_state;
            self.reset
        }
        fn set_dequeue(&mut self, value: u64) -> Option<u8> {
            self.calls.push(value);
            self.state = self.set_state;
            if !self.wrong_readback {
                self.dequeue = value;
            }
            self.set
        }
    }
    #[test]
    fn completed_stall_skips_whole_td_in_both_producer_cycles() {
        for producer in [0x1030, 0x1031] {
            let mut h = Fake::new();
            assert_eq!(recover_stall(&mut h, producer), Ok(()));
            assert_eq!(h.calls, [0, producer]);
            assert_eq!(h.dequeue, producer);
        }
    }
    #[test]
    fn unknown_or_active_state_never_resets_or_moves_dequeue() {
        for state in [0, 1, 3, 4, 7] {
            let mut h = Fake {
                state,
                ..Fake::new()
            };
            assert_eq!(
                recover_stall(&mut h, 0x1031).unwrap_err().stage,
                Stage::Halted
            );
            assert!(h.calls.is_empty());
        }
        for producer in [0, 1, 0x1032, 0x103f] {
            let mut h = Fake::new();
            assert_eq!(
                recover_stall(&mut h, producer).unwrap_err().stage,
                Stage::Target
            );
            assert!(h.calls.is_empty());
        }
    }
    #[test]
    fn failed_or_timed_out_reset_cannot_move_dequeue() {
        for reset in [None, Some(6), Some(19)] {
            let mut h = Fake {
                reset,
                ..Fake::new()
            };
            assert_eq!(
                recover_stall(&mut h, 0x1031).unwrap_err().stage,
                Stage::Reset
            );
            assert_eq!(h.calls, [0]);
        }
        let mut h = Fake {
            reset_state: 2,
            ..Fake::new()
        };
        assert_eq!(
            recover_stall(&mut h, 0x1031).unwrap_err().stage,
            Stage::Stopped
        );
        assert_eq!(h.calls, [0]);
    }
    #[test]
    fn failed_dequeue_and_wrong_readback_do_not_license_setup() {
        for set in [None, Some(6), Some(19)] {
            let mut h = Fake { set, ..Fake::new() };
            assert_eq!(
                recover_stall(&mut h, 0x1031).unwrap_err().stage,
                Stage::Dequeue
            );
        }
        for (set_state, wrong_readback) in [(1, false), (3, true)] {
            let mut h = Fake {
                set_state,
                wrong_readback,
                ..Fake::new()
            };
            assert_eq!(
                recover_stall(&mut h, 0x1031).unwrap_err().stage,
                Stage::Readback
            );
        }
    }
}
