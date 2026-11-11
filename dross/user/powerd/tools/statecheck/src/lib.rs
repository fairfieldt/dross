//! Read-only acceptance parser, not an SMC source or power controller.
#![no_std]
use dross_rt::protocol::{frame::Frame, schema};
use powerd::{
    battery::{self, Snapshot},
    wire,
};

pub const OBSERVATION_NS: u64 = 25_000_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Describe,
    State,
}
impl Operation {
    pub fn ordinal(self) -> u32 {
        match self {
            Self::Describe => schema::POWER_DESCRIBE,
            Self::State => schema::POWER_STATE,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Frame,
    Correlation,
    Description,
    Snapshot,
    Freshness,
    Generation,
    Status(i32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Description {
        potential_fields: u32,
        operations: u32,
        platform: u32,
    },
    State(Snapshot),
    Unavailable(i32),
}
pub fn parse(
    bytes: &[u8],
    handles: usize,
    op: Operation,
    id: u64,
    now: u64,
) -> Result<Reply, Error> {
    let f = Frame::parse(bytes, handles).map_err(|_| Error::Frame)?;
    if handles != 0
        || !f
            .header
            .supported(schema::PROTOCOL_POWER, schema::MAJOR_POWER)
        || f.header.kind != schema::KIND_REPLY
    {
        return Err(Error::Frame);
    }
    if f.header.ordinal != op.ordinal() || f.header.request_id != id {
        return Err(Error::Correlation);
    }
    let status = i32::from_le_bytes(f.body.get(..4).ok_or(Error::Frame)?.try_into().unwrap());
    let data = &f.body[4..];
    if status != schema::STATUS_OK {
        if !data.is_empty() {
            return Err(Error::Frame);
        }
        return if op == Operation::State
            && matches!(
                status,
                schema::STATUS_UNAVAILABLE | schema::STATUS_TIMED_OUT
            ) {
            Ok(Reply::Unavailable(status))
        } else {
            Err(Error::Status(status))
        };
    }
    match op {
        Operation::Describe => {
            if data.len() != 16 {
                return Err(Error::Description);
            }
            let d = |n| u32::from_le_bytes(data[n..n + 4].try_into().unwrap());
            if (d(0), d(8), d(12)) != (battery::FIELDS, wire::PLATFORM_APPLE, 0) || d(4) & 3 != 3 {
                return Err(Error::Description);
            }
            Ok(Reply::Description {
                potential_fields: d(0),
                operations: d(4),
                platform: d(8),
            })
        }
        Operation::State => {
            let snapshot = Snapshot::decode(data).ok_or(Error::Snapshot)?;
            if !snapshot.usable(now) {
                return Err(Error::Freshness);
            }
            Ok(Reply::State(snapshot))
        }
    }
}
#[derive(Default)]
pub struct Generations {
    previous: Option<Snapshot>,
    distinct: u32,
}
impl Generations {
    /// Returns true only for a new, valid, fresh generation. Repeated replies
    /// cannot count twice or mutate a published generation behind the client.
    pub fn observe(&mut self, snapshot: Snapshot, now: u64) -> Result<bool, Error> {
        if !snapshot.usable(now) {
            return Err(Error::Freshness);
        }
        if let Some(previous) = self.previous {
            if snapshot.generation == previous.generation {
                return if snapshot == previous {
                    Ok(false)
                } else {
                    Err(Error::Generation)
                };
            }
            if snapshot.generation < previous.generation
                || snapshot.started_ns < previous.finished_ns
            {
                return Err(Error::Generation);
            }
        }
        self.previous = Some(snapshot);
        self.distinct = self.distinct.checked_add(1).ok_or(Error::Generation)?;
        Ok(true)
    }
    pub fn count(&self) -> u32 {
        self.distinct
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use powerd::wire::Request;
    fn sample() -> Snapshot {
        Snapshot {
            valid: battery::CAPACITY | battery::CURRENT,
            capacity_percent: 0,
            current_ma: -900,
            started_ns: 1,
            finished_ns: 2,
            generation: 1,
            ..Snapshot::default()
        }
    }
    #[test]
    fn exact_reply_type_units_ids_masks_canonical_invalid_and_freshness() {
        let s = sample();
        let r = wire::respond(
            Request {
                ordinal: Operation::State.ordinal(),
                id: 7,
                deadline: 100,
            },
            Some(s),
            3,
            false,
        );
        assert_eq!(
            parse(r.bytes(), 0, Operation::State, 7, 3),
            Ok(Reply::State(s))
        );
        assert_eq!(
            parse(r.bytes(), 0, Operation::State, 8, 3),
            Err(Error::Correlation)
        );
        assert!(parse(r.bytes(), 1, Operation::State, 7, 3).is_err());
        for end in 0..r.bytes().len() {
            assert!(parse(&r.bytes()[..end], 0, Operation::State, 7, 3).is_err());
        }
        for (offset, value) in [(36 + 3, 0x80), (36 + 36, 1), (36 + 56, 1)] {
            let mut b = r.bytes().to_vec();
            b[offset] = value;
            assert!(parse(&b, 0, Operation::State, 7, 3).is_err());
        }
        assert_eq!(
            parse(r.bytes(), 0, Operation::State, 7, 2 + battery::MAX_AGE_NS),
            Err(Error::Freshness)
        );
    }
    #[test]
    fn generations_require_two_real_updates_not_repeats_or_old_mutated_fields() {
        let s = sample();
        let mut seen = Generations::default();
        assert_eq!(seen.observe(s, 3), Ok(true));
        assert_eq!(seen.observe(s, 4), Ok(false));
        assert_eq!(seen.count(), 1);
        let mut changed = s;
        changed.capacity_percent = 1;
        assert_eq!(seen.observe(changed, 4), Err(Error::Generation));
        changed.generation = 2;
        changed.started_ns = 5;
        changed.finished_ns = 6;
        assert_eq!(seen.observe(changed, 7), Ok(true));
        assert_eq!(seen.count(), 2);
        assert_eq!(seen.observe(s, 8), Err(Error::Generation));
    }
    #[test]
    fn description_and_unavailable_are_explicit_never_fallback_samples() {
        let r = wire::respond(
            Request {
                ordinal: Operation::Describe.ordinal(),
                id: 1,
                deadline: 100,
            },
            None,
            3,
            false,
        );
        assert!(matches!(
            parse(r.bytes(), 0, Operation::Describe, 1, 3),
            Ok(Reply::Description {
                operations: 0xb,
                ..
            })
        ));
        let r = wire::respond(
            Request {
                ordinal: Operation::State.ordinal(),
                id: 2,
                deadline: 100,
            },
            None,
            3,
            false,
        );
        assert_eq!(
            parse(r.bytes(), 0, Operation::State, 2, 3),
            Ok(Reply::Unavailable(schema::STATUS_UNAVAILABLE))
        );
    }
}
