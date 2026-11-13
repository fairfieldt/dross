// SPDX-License-Identifier: GPL-2.0-only
//! Native reply consistency only. These parsed values create no kernel authority.
use admac_muted_plan::Fault;
use dross_abi::sio_admac_guard as g;
pub struct Enrollment {
    pub(crate) request: g::Request,
    floor: u64,
    previous: u64,
    generation: u64,
}
impl Enrollment {
    pub fn checked(
        request: g::Request,
        reply: g::Reply,
        before: u64,
        now: u64,
    ) -> Result<Self, Fault> {
        if reply.epoch != 1
            || reply.deny_epoch != request.deny_epoch
            || reply.deadline != request.deadline
            || reply.floor < before
            || reply.floor > now
            || now >= request.deadline
            || reply.phase != g::PHASE_ROOT_RETAINED
            || reply.generation != 0
            || reply.root_bytes != 16384
            || reply.error != 0
        {
            return Err(Fault::Guard);
        }
        Ok(Self {
            request: g::Request {
                op: g::CAPTURE,
                epoch: reply.epoch,
                ..request
            },
            floor: reply.floor,
            previous: reply.floor,
            generation: 0,
        })
    }
    pub fn capture(
        &mut self,
        reply: &g::Reply,
        before: u64,
        now: u64,
        original: &[u32; 54],
    ) -> Result<(), Fault> {
        if self.generation >= 2
            || reply.epoch != self.request.epoch
            || reply.deny_epoch != self.request.deny_epoch
            || reply.deadline != self.request.deadline
            || reply.floor != self.floor
            || reply.floor == 0
            || reply.floor > reply.previous_end
            || reply.previous_end < self.previous
            || reply.started < reply.previous_end
            || reply.started < before
            || reply.finished < reply.started
            || reply.finished > now
            || now >= self.request.deadline
            || reply.phase != g::PHASE_FRESH_RETAINED
            || reply.generation != self.generation + 1
            || reply.loads != 944
            || reply.root_bytes != 16384
            || reply.error != 0
        {
            return Err(Fault::Guard);
        }
        for (i, &raw) in reply.words.iter().enumerate() {
            let expected = match i {
                8 => raw,
                14 => 0x102,
                21 => 4,
                24 => 0,
                _ => original[i],
            };
            if raw != expected
                || i == 8
                    && (raw & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 255
                        || raw & !(255 | (3 << 8)) != original[8] & !(255 | (3 << 8)))
            {
                return Err(Fault::Guard);
            }
        }
        self.previous = reply.finished;
        self.generation += 1;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (Enrollment, g::Reply, [u32; 54]) {
        let request = g::Request {
            op: g::ENROLL,
            deny: 1,
            pmgr: 2,
            route: 3,
            deny_epoch: 1,
            deadline: 1000,
            epoch: 0,
        };
        let reply = g::Reply {
            epoch: 1,
            deny_epoch: 1,
            phase: g::PHASE_ROOT_RETAINED,
            floor: 10,
            deadline: 1000,
            root_bytes: 16384,
            ..Default::default()
        };
        let e = Enrollment::checked(request, reply, 9, 11).unwrap();
        let mut original = [0; 54];
        original[8] = 0x200;
        let mut words = original;
        words[8] = 0x2ff;
        words[14] = 0x102;
        words[21] = 4;
        (
            e,
            g::Reply {
                phase: g::PHASE_FRESH_RETAINED,
                generation: 1,
                previous_end: 11,
                started: 12,
                finished: 20,
                loads: 944,
                words,
                ..reply
            },
            original,
        )
    }
    #[test]
    fn exactly_two_ordered_frames() {
        let (mut e, mut v, o) = setup();
        e.capture(&v, 12, 21, &o).unwrap();
        v.generation = 2;
        v.previous_end = 21;
        v.started = 22;
        v.finished = 30;
        e.capture(&v, 22, 31, &o).unwrap();
        assert!(e.capture(&v, 22, 31, &o).is_err());
    }
    #[test]
    fn each_reply_field_and_word_is_checked() {
        for field in 0..12 {
            let (mut e, mut v, o) = setup();
            match field {
                0 => v.epoch += 1,
                1 => v.deny_epoch += 1,
                2 => v.deadline += 1,
                3 => v.floor += 1,
                4 => v.previous_end = 9,
                5 => v.started = 10,
                6 => v.finished = 11,
                7 => v.phase = 1,
                8 => v.generation = 2,
                9 => v.loads -= 1,
                10 => v.root_bytes = 0,
                _ => v.error = 1,
            };
            assert!(e.capture(&v, 12, 21, &o).is_err(), "field {field}");
        }
        for i in 0..54 {
            let (mut e, mut v, o) = setup();
            v.words[i] ^= 1;
            assert!(e.capture(&v, 12, 21, &o).is_err(), "word {i}");
        }
        for (before, now) in [(13, 21), (12, 19), (12, 1000)] {
            let (mut e, v, o) = setup();
            assert!(e.capture(&v, before, now, &o).is_err());
        }
    }
}
