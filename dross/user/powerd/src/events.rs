// SPDX-License-Identifier: GPL-2.0-or-later
//! Coalesced read-only observations, independent of the platform sampler.
//! Revisions include refresh/validity/loss transitions, not a hardware event
//! history. No subscriber can acknowledge hardware quiescence or select policy.
use crate::battery::{self, Snapshot};

pub const BYTES: usize = 24 + battery::BYTES;
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Available = 0,
    NotReady = 1,
    Stale = 2,
    SourceLost = 3,
    InvalidSource = 4,
}
impl Availability {
    fn decode(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::Available,
            1 => Self::NotReady,
            2 => Self::Stale,
            3 => Self::SourceLost,
            4 => Self::InvalidSource,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub revision: u64,
    /// Service capture time. Snapshot times still bound measurement freshness.
    pub observed_ns: u64,
    pub availability: Availability,
    pub snapshot: Option<Snapshot>,
}
impl Event {
    pub fn encode(self) -> [u8; BYTES] {
        let mut bytes = [0; BYTES];
        bytes[..8].copy_from_slice(&self.revision.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.observed_ns.to_le_bytes());
        bytes[16..20].copy_from_slice(&(self.availability as u32).to_le_bytes());
        if let Some(snapshot) = self.snapshot {
            bytes[24..].copy_from_slice(&snapshot.encode());
        }
        bytes
    }
    pub fn decode(bytes: &[u8], now: u64) -> Option<Self> {
        if bytes.len() != BYTES || bytes[20..24] != [0; 4] {
            return None;
        }
        let event = Self {
            revision: u64::from_le_bytes(bytes[..8].try_into().ok()?),
            observed_ns: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            availability: Availability::decode(u32::from_le_bytes(bytes[16..20].try_into().ok()?))?,
            snapshot: None,
        };
        if event.revision == 0 || event.observed_ns > now {
            return None;
        }
        if event.availability == Availability::Available {
            let snapshot = Snapshot::decode(&bytes[24..])?;
            if !snapshot.usable(now) || snapshot.finished_ns > event.observed_ns {
                return None;
            }
            Some(Self {
                snapshot: Some(snapshot),
                ..event
            })
        } else {
            (bytes[24..] == [0; battery::BYTES]).then_some(event)
        }
    }
    /// Compare two complete observations, including validity loss. Coalescing
    /// may skip intermediate changes; callers always receive the current state.
    pub fn changed_fields(self, previous: Self) -> u32 {
        let old = previous.snapshot.unwrap_or_default();
        let new = self.snapshot.unwrap_or_default();
        let mut changed = old.valid ^ new.valid;
        changed |= (old.flags ^ new.flags) & (old.valid | new.valid) & battery::FLAGS;
        for (bit, differs) in [
            (
                battery::CAPACITY,
                old.capacity_percent != new.capacity_percent,
            ),
            (battery::VOLTAGE, old.voltage_mv != new.voltage_mv),
            (battery::CURRENT, old.current_ma != new.current_ma),
            (
                battery::TEMPERATURE,
                old.temperature_mc != new.temperature_mc,
            ),
            (
                battery::FULL_CHARGE,
                old.full_charge_mah != new.full_charge_mah,
            ),
            (
                battery::DESIGN_CHARGE,
                old.design_charge_mah != new.design_charge_mah,
            ),
        ] {
            if differs && (old.valid | new.valid) & bit != 0 {
                changed |= bit;
            }
        }
        changed
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// No new owner batch yet. This cannot refresh an existing measurement.
    Pending,
    Snapshot(Snapshot),
    /// The accepted private transport was lost; no automatic source replay.
    Lost,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Clock,
    Exhausted,
}
/// One bounded current event and one source generation, never a replay queue.
pub struct Cache {
    current: Option<Event>,
    source: Option<Snapshot>,
    terminal: Option<Availability>,
    last_now: Option<u64>,
    failed: Option<Fault>,
    /// The last revision a previous run of powerd published: this run's first is above it, so a client's watch
    /// handed over with its connection (after_revision) is never ahead of the events it waits for.
    floor: u64,
}
impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}
impl Cache {
    pub const fn new() -> Self {
        Self {
            current: None,
            source: None,
            terminal: None,
            last_now: None,
            failed: None,
            floor: 0,
        }
    }
    /// The newest revision published so far (0 before the first), for a restart handoff.
    pub fn revision(&self) -> u64 {
        self.current.map_or(self.floor, |e| e.revision)
    }
    /// Continues a previous run's numbering: the next event is above `revision`.
    pub fn resume_from(&mut self, revision: u64) {
        if self.current.is_none() {
            self.floor = revision;
        }
    }
    pub fn invalid_source(&self) -> bool {
        self.terminal == Some(Availability::InvalidSource)
    }
    pub fn failed(&self) -> bool {
        self.failed.is_some()
    }
    pub fn current(&self) -> Option<Event> {
        self.current
    }
    pub fn update(&mut self, input: Input, now: u64) -> Result<Event, Fault> {
        if let Some(fault) = self.failed {
            return Err(fault);
        }
        if self.last_now.is_some_and(|last| now < last) {
            self.failed = Some(Fault::Clock);
            return Err(Fault::Clock);
        }
        self.last_now = Some(now);
        let mut refreshed = false;
        if self.terminal.is_none() {
            match input {
                Input::Lost => self.terminal = Some(Availability::SourceLost),
                Input::Pending => {}
                Input::Snapshot(snapshot) => {
                    // The owner's startup default has no completed generation.
                    if snapshot == Snapshot::default() && self.source.is_none() {
                        // Still NotReady; no new revision for repeated queries.
                    } else if self.source == Some(snapshot) {
                        // A repeated cached owner reply ages normally. It is
                        // neither a new measurement nor a protocol violation.
                    } else if Snapshot::decode(&snapshot.encode()) != Some(snapshot)
                        || snapshot.generation == 0
                        || snapshot.started_ns > snapshot.finished_ns
                        || snapshot.finished_ns > now
                        || (snapshot.valid != 0
                            && snapshot.finished_ns - snapshot.started_ns > battery::MAX_WINDOW_NS)
                        || self.source.is_some_and(|old| {
                            if snapshot.generation == old.generation {
                                snapshot != old
                            } else {
                                snapshot.generation < old.generation
                                    || snapshot.started_ns < old.finished_ns
                            }
                        })
                    {
                        self.terminal = Some(Availability::InvalidSource);
                    } else if self.source != Some(snapshot) {
                        self.source = Some(snapshot);
                        refreshed = true;
                    }
                }
            }
        }
        let (availability, snapshot) = if let Some(terminal) = self.terminal {
            (terminal, None)
        } else {
            match self.source {
                Some(s) if s.usable(now) => (Availability::Available, Some(s)),
                Some(s) if s.valid != 0 => (Availability::Stale, None),
                _ => (Availability::NotReady, None),
            }
        };
        if let Some(current) = self.current {
            if !refreshed && current.availability == availability && current.snapshot == snapshot {
                return Ok(current);
            }
        }
        let revision = match self.current.map_or(self.floor.checked_add(1), |e| e.revision.checked_add(1)) {
            Some(revision) => revision,
            None => {
                self.failed = Some(Fault::Exhausted);
                return Err(Fault::Exhausted);
            }
        };
        let event = Event {
            revision,
            observed_ns: now,
            availability,
            snapshot,
        };
        self.current = Some(event);
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(generation: u64, now: u64, online: bool) -> Snapshot {
        Snapshot {
            valid: battery::CAPACITY | battery::ADAPTER_ONLINE,
            flags: if online { battery::ADAPTER_ONLINE } else { 0 },
            generation,
            capacity_percent: 50,
            started_ns: now,
            finished_ns: now,
            ..Snapshot::default()
        }
    }
    #[test]
    fn a_restarted_run_numbers_its_events_above_the_previous_runs() {
        let mut cache = Cache::new();
        assert_eq!(cache.revision(), 0);
        cache.resume_from(41);
        assert_eq!(cache.revision(), 41);
        let first = cache.update(Input::Snapshot(sample(1, 3, true)), 3).unwrap();
        assert_eq!(first.revision, 42);
        cache.resume_from(7);
        assert_eq!(cache.update(Input::Snapshot(sample(2, 4, false)), 4).unwrap().revision, 43);
    }
    #[test]
    fn repeated_queries_do_not_refresh_or_emit_and_real_batches_coalesce() {
        let mut cache = Cache::new();
        let initial = cache.update(Input::Pending, 1).unwrap();
        assert_eq!(
            (initial.revision, initial.availability),
            (1, Availability::NotReady)
        );
        assert_eq!(
            cache.update(Input::Snapshot(Snapshot::default()), 2),
            Ok(initial)
        );
        let first = cache
            .update(Input::Snapshot(sample(1, 3, true)), 3)
            .unwrap();
        assert_eq!(
            cache.update(Input::Snapshot(sample(1, 3, true)), 4),
            Ok(first)
        );
        let refresh = cache
            .update(Input::Snapshot(sample(2, 5, true)), 5)
            .unwrap();
        assert_eq!(refresh.revision, first.revision + 1);
        assert_eq!(refresh.changed_fields(first), 0);
        let off = cache
            .update(Input::Snapshot(sample(3, 6, false)), 6)
            .unwrap();
        assert_eq!(off.changed_fields(first), battery::ADAPTER_ONLINE);
        assert_eq!(cache.current(), Some(off));
    }
    #[test]
    fn old_repeated_snapshot_expires_and_fresh_sample_can_recover() {
        let mut cache = Cache::new();
        let s = sample(1, 1, true);
        let first = cache.update(Input::Snapshot(s), 1).unwrap();
        assert_eq!(
            cache.update(Input::Pending, battery::MAX_AGE_NS + 1),
            Ok(first)
        );
        let stale = cache
            .update(Input::Snapshot(s), battery::MAX_AGE_NS + 2)
            .unwrap();
        assert_eq!(stale.availability, Availability::Stale);
        assert_eq!(stale.changed_fields(first), first.snapshot.unwrap().valid);
        assert_eq!(
            Event::decode(&stale.encode(), stale.observed_ns),
            Some(stale)
        );
        let next = sample(2, stale.observed_ns + 1, false);
        assert_eq!(
            cache
                .update(Input::Snapshot(next), next.finished_ns)
                .unwrap()
                .availability,
            Availability::Available
        );
    }
    #[test]
    fn transport_loss_and_mutated_generations_are_sticky_not_new_authority() {
        for invalid in [false, true] {
            let mut cache = Cache::new();
            let first = sample(2, 2, true);
            cache.update(Input::Snapshot(first), 2).unwrap();
            let event = cache
                .update(
                    if invalid {
                        Input::Snapshot(Snapshot {
                            capacity_percent: 51,
                            ..first
                        })
                    } else {
                        Input::Lost
                    },
                    3,
                )
                .unwrap();
            assert_eq!(
                event.availability,
                if invalid {
                    Availability::InvalidSource
                } else {
                    Availability::SourceLost
                }
            );
            assert!(event.snapshot.is_none());
            assert_eq!(
                cache.update(Input::Snapshot(sample(3, 4, false)), 4),
                Ok(event)
            );
        }
    }
    #[test]
    fn future_bad_shape_and_regressed_batches_fail_closed() {
        for bad in [
            Snapshot {
                flags: 1,
                ..sample(1, 2, false)
            },
            sample(0, 2, true),
            sample(1, 20, true),
            sample(1, 1, true),
        ] {
            let mut cache = Cache::new();
            cache
                .update(Input::Snapshot(sample(2, 2, true)), 2)
                .unwrap();
            assert_eq!(
                cache.update(Input::Snapshot(bad), 3).unwrap().availability,
                Availability::InvalidSource
            );
        }
    }
    #[test]
    fn first_old_sample_is_stale_not_a_transport_or_generation_failure() {
        let mut cache = Cache::new();
        let old = sample(1, 1, false);
        let now = battery::MAX_AGE_NS + 2;
        assert_eq!(
            cache
                .update(Input::Snapshot(old), now)
                .unwrap()
                .availability,
            Availability::Stale
        );
        assert!(!cache.invalid_source());
        assert_eq!(
            cache
                .update(Input::Snapshot(sample(2, now + 1, true)), now + 1)
                .unwrap()
                .availability,
            Availability::Available
        );
        let invalid_batch = Snapshot {
            generation: 3,
            started_ns: now + 2,
            finished_ns: now + 2 + battery::MAX_WINDOW_NS + 1,
            ..Snapshot::default()
        };
        assert_eq!(
            cache
                .update(Input::Snapshot(invalid_batch), invalid_batch.finished_ns)
                .unwrap()
                .availability,
            Availability::NotReady
        );
    }
    #[test]
    fn clock_failure_and_revision_exhaustion_never_publish_another_event() {
        let mut cache = Cache::new();
        let first = cache.update(Input::Pending, 2).unwrap();
        assert_eq!(cache.update(Input::Pending, 1), Err(Fault::Clock));
        assert_eq!(cache.update(Input::Pending, 10), Err(Fault::Clock));
        assert_eq!(cache.current(), Some(first));
        let mut cache = Cache::new();
        cache.current = Some(Event {
            revision: u64::MAX,
            ..first
        });
        assert_eq!(
            cache.update(Input::Snapshot(sample(1, 3, true)), 3),
            Err(Fault::Exhausted)
        );
    }
    #[test]
    fn wire_is_canonical_and_never_returns_unavailable_old_values() {
        let event = Event {
            revision: 1,
            observed_ns: 3,
            availability: Availability::Available,
            snapshot: Some(sample(1, 2, true)),
        };
        assert_eq!(Event::decode(&event.encode(), 3), Some(event));
        for index in [16, 20, 63] {
            let mut b = event.encode();
            b[index] = 0xff;
            assert!(Event::decode(&b, 3).is_none());
        }
        assert!(Event::decode(&event.encode(), 2).is_none());
        assert!(Event::decode(&event.encode(), battery::MAX_AGE_NS + 3).is_none());
        let mut unavailable = event.encode();
        unavailable[16..20].copy_from_slice(&(Availability::SourceLost as u32).to_le_bytes());
        assert!(Event::decode(&unavailable, 3).is_none());
    }
}
