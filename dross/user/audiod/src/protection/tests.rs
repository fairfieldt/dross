//! Policy/proof simulation only: there is no physical amplifier or timer here.
use super::*;

const BOOT: u64 = 1_000_000_000;
const PERIOD: u64 = 85_333_334;
const GAINS: [i32; 4] = [1500, 1500, 1200, 1200]; // Synthetic owner readbacks.
const MINIMUM: [i32; 4] = [-4000, -4000, -8000, -8000]; // Synthetic codec bounds.
const REDUCTIONS: [i32; 4] = [-200, -200, -300, -300];

fn config() -> OwnerConfig {
    OwnerConfig::j413_48k(GAINS, MINIMUM).unwrap()
}
fn stamp(sequence: u64) -> FeedbackStamp {
    FeedbackStamp {
        profile: Profile::J41348kS16,
        epoch: 7,
        sequence,
        capture_started_ns: BOOT + (sequence - 1) * PERIOD,
        capture_completed_ns: BOOT + sequence * PERIOD,
        rate_hz: RATE_HZ,
        channels: CHANNELS,
        frames: FRAMES,
        sample_bits: SAMPLE_BITS,
        amp_gain_mb: GAINS,
    }
}
fn mute(guard: &mut Guard, now: u64) {
    let Some(Command::Mute { id, .. }) = guard.status(now).pending else {
        panic!("missing actual mute request")
    };
    guard
        .acknowledge_mute(
            now,
            Ok(MuteReadback {
                command: id,
                observed_ns: now,
                muted_mask: 15,
            }),
        )
        .unwrap();
}
fn apply(guard: &mut Guard, now: u64) -> Command {
    let command = guard.status(now).pending.unwrap();
    let Command::ApplyAndArm {
        id,
        decision,
        deadline_ns,
        ..
    } = command
    else {
        panic!("not apply")
    };
    guard
        .acknowledge_apply(
            now,
            Ok(AttenuationReadback {
                command: id,
                observed_ns: now,
                attenuation_mb: decision.attenuation_mb,
            }),
            Ok(TimerArmAck {
                command: id,
                observed_ns: now,
                deadline_ns,
            }),
        )
        .unwrap();
    command
}
fn model(guard: &mut Guard, stamp: FeedbackStamp) {
    let now = stamp.capture_completed_ns;
    guard.complete_feedback(now, stamp, SAMPLES).unwrap();
    guard
        .model_decision(now, ModelDecision::from_slice(stamp, &REDUCTIONS))
        .unwrap();
}
fn armed() -> (Guard, Command) {
    let mut guard = Guard::new(BOOT, 7, config()).unwrap();
    mute(&mut guard, BOOT);
    let first = stamp(1);
    model(&mut guard, first);
    let command = apply(&mut guard, first.capture_completed_ns);
    (guard, command)
}
fn blocked(guard: &mut Guard, now: u64) {
    let state = guard.status(now);
    assert!(!state.output_eligible);
    assert!(
        !state.mute_confirmed,
        "a mute request is not actual mute proof"
    );
    assert!(matches!(state.pending, Some(Command::Mute { .. })));
}

#[test]
fn cold_start_needs_actual_mute_all_gains_and_independent_timer() {
    let mut guard = Guard::new(BOOT, 7, config()).unwrap();
    blocked(&mut guard, BOOT);
    let first = stamp(1);
    model(&mut guard, first);
    blocked(&mut guard, first.capture_completed_ns);
    mute(&mut guard, first.capture_completed_ns);
    let pending = guard.status(first.capture_completed_ns);
    assert!(!pending.output_eligible && !pending.mute_confirmed);
    assert!(matches!(pending.pending, Some(Command::ApplyAndArm { .. })));
    apply(&mut guard, first.capture_completed_ns);
    let ready = guard.status(first.capture_completed_ns);
    assert!(ready.output_eligible && !ready.mute_confirmed);
    assert_eq!(
        ready.deadline_ns,
        Some(first.capture_completed_ns + WATCHDOG_NS)
    );
    assert_eq!(ready.pending, None);
}

#[test]
fn healthy_update_keeps_only_old_proof_until_the_whole_new_apply_is_observed() {
    let (mut guard, _) = armed();
    let first_deadline = stamp(1).capture_completed_ns + WATCHDOG_NS;
    let next = stamp(2);
    guard
        .complete_feedback(next.capture_completed_ns, next, SAMPLES)
        .unwrap();
    assert_eq!(
        guard.status(next.capture_completed_ns).deadline_ns,
        Some(first_deadline)
    );
    guard
        .model_decision(
            next.capture_completed_ns,
            ModelDecision::from_slice(next, &REDUCTIONS),
        )
        .unwrap();
    let waiting = guard.status(next.capture_completed_ns + 1);
    assert!(waiting.output_eligible);
    assert_eq!(waiting.deadline_ns, Some(first_deadline));
    assert!(matches!(waiting.pending, Some(Command::ApplyAndArm { .. })));
    apply(&mut guard, next.capture_completed_ns + 2);
    assert_eq!(
        guard.status(next.capture_completed_ns + 3).deadline_ns,
        Some(next.capture_completed_ns + WATCHDOG_NS)
    );
}

#[test]
fn independent_timer_expires_even_when_the_model_never_runs_again() {
    let (mut guard, command) = armed();
    // A fake independent driver timer retains the absolute arm from the actual
    // proof. No daemon heartbeat/control call occurs before it fires.
    let Command::ApplyAndArm { deadline_ns, .. } = command else {
        panic!()
    };
    assert_eq!(guard.watchdog(deadline_ns), Err(Error::Expired));
    blocked(&mut guard, deadline_ns);
    mute(&mut guard, deadline_ns + 1);
    let state = guard.status(deadline_ns + 2);
    assert!(state.mute_confirmed && !state.output_eligible);
    assert_eq!(state.blocked_reason, Some(Error::Expired));
    assert_eq!(
        guard.complete_feedback(deadline_ns + 2, stamp(2), SAMPLES),
        Err(Error::Blocked)
    );
}

#[test]
fn capture_and_pending_model_cannot_extend_old_deadline_or_resurrect_on_late_ack() {
    let (mut guard, _) = armed();
    let next = stamp(2);
    model(&mut guard, next);
    let Command::ApplyAndArm {
        id,
        deadline_ns,
        decision,
        ..
    } = guard.status(next.capture_completed_ns).pending.unwrap()
    else {
        panic!()
    };
    let old_deadline = stamp(1).capture_completed_ns + WATCHDOG_NS;
    assert_eq!(guard.watchdog(old_deadline), Err(Error::Expired));
    let late = old_deadline + 1;
    assert_eq!(
        guard.acknowledge_apply(
            late,
            Ok(AttenuationReadback {
                command: id,
                observed_ns: late,
                attenuation_mb: decision.attenuation_mb
            }),
            Ok(TimerArmAck {
                command: id,
                observed_ns: late,
                deadline_ns
            })
        ),
        Err(Error::Blocked)
    );
    blocked(&mut guard, late);
}

#[test]
fn status_polling_and_repeated_feedback_never_renew_the_lease() {
    let (mut guard, _) = armed();
    let end = stamp(1).capture_completed_ns;
    for n in 1..10 {
        assert_eq!(guard.status(end + n).deadline_ns, Some(end + WATCHDOG_NS));
    }
    assert_eq!(
        guard.complete_feedback(end + 10, stamp(1), SAMPLES),
        Err(Error::Replay)
    );
    blocked(&mut guard, end + 10);
}

#[test]
fn advancing_a_sequence_without_a_new_capture_cannot_renew() {
    let (mut guard, _) = armed();
    let end = stamp(1).capture_completed_ns;
    let forged = FeedbackStamp {
        sequence: 2,
        ..stamp(1)
    };
    assert_eq!(
        guard.complete_feedback(end + 1, forged, SAMPLES),
        Err(Error::Interval)
    );
    blocked(&mut guard, end + 1);

    let (mut guard, _) = armed();
    let next = stamp(2);
    let now = next.capture_completed_ns;
    model(&mut guard, next);
    assert_eq!(
        guard.model_decision(now, ModelDecision::from_slice(next, &REDUCTIONS)),
        Err(Error::Provenance)
    );
    blocked(&mut guard, now);
}

#[test]
fn exact_codec_minimum_and_zero_are_admissible_without_clamping() {
    for values in [MINIMUM, [0; SPEAKERS]] {
        let mut guard = Guard::new(BOOT, 7, config()).unwrap();
        mute(&mut guard, BOOT);
        let first = stamp(1);
        let now = first.capture_completed_ns;
        guard.complete_feedback(now, first, SAMPLES).unwrap();
        guard
            .model_decision(now, ModelDecision::from_slice(first, &values))
            .unwrap();
        let Some(Command::ApplyAndArm { decision, .. }) = guard.status(now).pending else {
            panic!()
        };
        assert_eq!(decision.attenuation_mb, values);
        apply(&mut guard, now);
        assert!(guard.status(now).output_eligible);
    }
}

#[test]
fn forged_provenance_rate_shape_interval_and_future_data_fail_closed() {
    let good = stamp(1);
    let mut cases = [(good, SAMPLES, Error::Epoch); 12];
    cases[0].0.epoch += 1;
    cases[1] = (
        FeedbackStamp {
            amp_gain_mb: [0; 4],
            ..good
        },
        SAMPLES,
        Error::Provenance,
    );
    cases[2] = (
        FeedbackStamp {
            rate_hz: 96_000,
            ..good
        },
        SAMPLES,
        Error::Rate,
    );
    cases[3] = (
        FeedbackStamp {
            channels: 7,
            ..good
        },
        SAMPLES,
        Error::Shape,
    );
    cases[4] = (
        FeedbackStamp {
            frames: 4095,
            ..good
        },
        SAMPLES,
        Error::Shape,
    );
    cases[5] = (
        FeedbackStamp {
            sample_bits: 32,
            ..good
        },
        SAMPLES,
        Error::Shape,
    );
    cases[6] = (good, SAMPLES - 1, Error::Shape);
    cases[7] = (good, SAMPLES + 1, Error::Shape);
    cases[8] = (
        FeedbackStamp {
            capture_started_ns: good.capture_completed_ns,
            ..good
        },
        SAMPLES,
        Error::Interval,
    );
    cases[9] = (
        FeedbackStamp {
            capture_started_ns: good.capture_started_ns + 1,
            capture_completed_ns: good.capture_completed_ns + 1,
            ..good
        },
        SAMPLES,
        Error::Future,
    );
    cases[10] = (
        FeedbackStamp {
            sequence: 2,
            ..good
        },
        SAMPLES,
        Error::MissingFeedback,
    );
    cases[11] = (
        FeedbackStamp {
            sequence: 0,
            ..good
        },
        SAMPLES,
        Error::Replay,
    );
    for (value, samples, error) in cases {
        let mut guard = Guard::new(BOOT, 7, config()).unwrap();
        mute(&mut guard, BOOT);
        assert_eq!(
            guard.complete_feedback(good.capture_completed_ns, value, samples),
            Err(error)
        );
        blocked(&mut guard, good.capture_completed_ns);
    }
}

#[test]
fn stale_whole_batch_overlap_and_deadline_overflow_are_rejected() {
    let mut guard = Guard::new(BOOT, 7, config()).unwrap();
    mute(&mut guard, BOOT);
    let stale = stamp(1);
    assert_eq!(
        guard.complete_feedback(stale.capture_started_ns + WATCHDOG_NS, stale, SAMPLES),
        Err(Error::Expired)
    );
    let (mut guard, _) = armed();
    let overlap = FeedbackStamp {
        capture_started_ns: stamp(1).capture_completed_ns - 1,
        capture_completed_ns: stamp(2).capture_completed_ns - 1,
        ..stamp(2)
    };
    assert_eq!(
        guard.complete_feedback(overlap.capture_completed_ns, overlap, SAMPLES),
        Err(Error::Interval)
    );
    let mut guard = Guard::new(u64::MAX - 10, 7, config()).unwrap();
    let overflow = FeedbackStamp {
        capture_started_ns: u64::MAX - 9,
        capture_completed_ns: u64::MAX - 8,
        ..stamp(1)
    };
    assert_eq!(
        guard.complete_feedback(u64::MAX - 8, overflow, SAMPLES),
        Err(Error::Interval)
    );
}

#[test]
fn next_sequence_cannot_hide_a_powered_capture_gap() {
    for gap in [1, 100_000_000] {
        let (mut guard, _) = armed();
        let previous = stamp(1);
        let start = previous.capture_completed_ns + gap;
        let next = FeedbackStamp {
            capture_started_ns: start,
            capture_completed_ns: start + PERIOD,
            ..stamp(2)
        };
        assert!(next.capture_completed_ns < previous.capture_completed_ns + WATCHDOG_NS);
        assert_eq!(
            guard.complete_feedback(next.capture_completed_ns, next, SAMPLES),
            Err(Error::Interval)
        );
        blocked(&mut guard, next.capture_completed_ns);
        assert_eq!(
            guard.model_decision(
                next.capture_completed_ns,
                ModelDecision::from_slice(next, &REDUCTIONS)
            ),
            Err(Error::Blocked)
        );
    }
}

#[test]
fn fixed_frame_count_requires_its_exact_sample_clock_duration() {
    for duration in [1, 85_333_332, 85_333_335] {
        let mut guard = Guard::new(BOOT, 7, config()).unwrap();
        mute(&mut guard, BOOT);
        let bad = FeedbackStamp {
            capture_started_ns: BOOT,
            capture_completed_ns: BOOT + duration,
            ..stamp(1)
        };
        assert_eq!(
            guard.complete_feedback(bad.capture_completed_ns, bad, SAMPLES),
            Err(Error::Interval)
        );
        blocked(&mut guard, bad.capture_completed_ns);
    }
}

#[test]
fn fixed_profile_accepts_floor_and_ceil_contiguous_sample_intervals() {
    let mut guard = Guard::new(BOOT, 7, config()).unwrap();
    mute(&mut guard, BOOT);
    let first = FeedbackStamp {
        capture_started_ns: BOOT,
        capture_completed_ns: BOOT + 85_333_333,
        ..stamp(1)
    };
    model(&mut guard, first);
    apply(&mut guard, first.capture_completed_ns);
    let second = FeedbackStamp {
        capture_started_ns: first.capture_completed_ns,
        capture_completed_ns: first.capture_completed_ns + 85_333_334,
        ..stamp(2)
    };
    model(&mut guard, second);
    apply(&mut guard, second.capture_completed_ns);
    assert!(guard.status(second.capture_completed_ns).output_eligible);
}

#[test]
fn model_must_echo_full_stamp_and_four_representable_nonpositive_reductions() {
    for which in 0..5 {
        let (mut guard, _) = armed();
        let next = stamp(2);
        let now = next.capture_completed_ns;
        guard.complete_feedback(now, next, SAMPLES).unwrap();
        let result = match which {
            0 => ModelDecision::from_slice(next, &[-1; 3]),
            1 => ModelDecision::from_slice(next, &[1, 0, 0, 0]),
            2 => ModelDecision::from_slice(next, &[-4001, -1, -1, -1]),
            3 => ModelDecision::from_slice(
                FeedbackStamp {
                    capture_started_ns: next.capture_started_ns + 1,
                    ..next
                },
                &REDUCTIONS,
            ),
            _ => Err(Error::ModelFailed),
        };
        assert!(guard.model_decision(now, result).is_err());
        blocked(&mut guard, now);
    }
    assert_eq!(OwnerConfig::j413_48k(GAINS, [1; 4]), Err(Error::GainBounds));
}

#[test]
fn partial_apply_wrong_readback_timer_and_uncertain_transport_require_mute() {
    for which in 0..7 {
        let (mut guard, _) = armed();
        let next = stamp(2);
        let now = next.capture_completed_ns;
        model(&mut guard, next);
        let Command::ApplyAndArm {
            id, deadline_ns, ..
        } = guard.status(now).pending.unwrap()
        else {
            panic!()
        };
        let mut read = AttenuationReadback {
            command: id,
            observed_ns: now + 1,
            attenuation_mb: REDUCTIONS,
        };
        let mut timer = TimerArmAck {
            command: id,
            observed_ns: now + 2,
            deadline_ns,
        };
        if which == 0 {
            read.attenuation_mb[3] += 1;
        }
        if which == 1 {
            timer.deadline_ns += 1;
        }
        if which == 2 {
            timer.observed_ns = now + 3;
        }
        if which == 3 {
            read.observed_ns = now - 1;
        }
        if which == 4 {
            timer.observed_ns = now;
        }
        let read = if which == 5 {
            AttenuationReadback::from_slice(id, now, &[-1; 3])
        } else {
            Ok(read)
        };
        let timer = if which == 6 {
            Err(Error::DriverFailed)
        } else {
            Ok(timer)
        };
        assert!(guard.acknowledge_apply(now + 2, read, timer).is_err());
        blocked(&mut guard, now + 2);
        let mute_id = guard.status(now + 2).pending.unwrap().id();
        assert_eq!(
            guard.acknowledge_mute(now + 3, Err(Error::DriverFailed)),
            Err(Error::DriverFailed)
        );
        assert_eq!(guard.status(now + 3).pending.unwrap().id(), mute_id);
        assert_eq!(
            guard.acknowledge_mute(
                now + 4,
                Ok(MuteReadback {
                    command: mute_id,
                    observed_ns: now + 4,
                    muted_mask: 7
                })
            ),
            Err(Error::Readback)
        );
        blocked(&mut guard, now + 4);
        mute(&mut guard, now + 5);
        assert!(guard.status(now + 5).mute_confirmed);
        assert!(!guard.status(now + 5).output_eligible);
    }
}

#[test]
fn stronger_codec_readback_is_allowed_only_with_bounds_and_complete_matching_proofs() {
    for which in 0..5 {
        let codec = OwnerConfig::j413_48k(GAINS, [-10050; SPEAKERS]).unwrap();
        let mut guard = Guard::new(BOOT, 7, codec).unwrap();
        let stale_command = guard.status(BOOT).pending.unwrap().id();
        mute(&mut guard, BOOT);
        let first = stamp(1);
        let now = first.capture_completed_ns;
        guard.complete_feedback(now, first, SAMPLES).unwrap();
        guard
            .model_decision(now, ModelDecision::from_slice(first, &[-1887; SPEAKERS]))
            .unwrap();
        let Some(Command::ApplyAndArm {
            id, deadline_ns, ..
        }) = guard.status(now).pending
        else {
            panic!()
        };
        let (actual, expected) = match which {
            0 => ([-1900; SPEAKERS], Ok(())),
            1 => ([-1850; SPEAKERS], Err(Error::Readback)),
            2 => ([-10051; SPEAKERS], Err(Error::Readback)),
            3 => ([-1900; SPEAKERS], Err(Error::Incomplete)),
            _ => ([-1900; SPEAKERS], Err(Error::WrongCommand)),
        };
        let readback = if which == 3 {
            AttenuationReadback::from_slice(id, now, &actual[..3])
        } else {
            Ok(AttenuationReadback {
                command: if which == 4 { stale_command } else { id },
                observed_ns: now,
                attenuation_mb: actual,
            })
        };
        assert_eq!(
            guard.acknowledge_apply(
                now,
                readback,
                Ok(TimerArmAck {
                    command: id,
                    observed_ns: now,
                    deadline_ns
                })
            ),
            expected
        );
        if expected.is_ok() {
            assert!(guard.status(now).output_eligible);
            assert_eq!(
                guard.status(now).deadline_ns,
                Some(first.capture_completed_ns + WATCHDOG_NS)
            );
        } else {
            blocked(&mut guard, now);
        }
    }
}

#[test]
fn stronger_actual_gain_must_respect_each_owners_distinct_minimum() {
    for index in 0..SPEAKERS {
        let mut guard = Guard::new(BOOT, 7, config()).unwrap();
        mute(&mut guard, BOOT);
        let first = stamp(1);
        let now = first.capture_completed_ns;
        guard.complete_feedback(now, first, SAMPLES).unwrap();
        guard
            .model_decision(now, ModelDecision::from_slice(first, &[-1887; SPEAKERS]))
            .unwrap();
        let Some(Command::ApplyAndArm {
            id, deadline_ns, ..
        }) = guard.status(now).pending
        else {
            panic!()
        };
        let mut actual = [-1900; SPEAKERS];
        actual[index] = MINIMUM[index] - 1;
        assert_eq!(
            guard.acknowledge_apply(
                now,
                Ok(AttenuationReadback {
                    command: id,
                    observed_ns: now,
                    attenuation_mb: actual
                }),
                Ok(TimerArmAck {
                    command: id,
                    observed_ns: now,
                    deadline_ns
                })
            ),
            Err(Error::Readback)
        );
        blocked(&mut guard, now);
    }
}

#[test]
fn suspend_disconnect_and_resume_invalidate_old_acknowledgments() {
    for suspend in [false, true] {
        let (mut guard, old) = armed();
        let now = stamp(1).capture_completed_ns + 1;
        if suspend {
            guard.suspend(now).unwrap();
        } else {
            guard.disconnect(now).unwrap();
        }
        blocked(&mut guard, now);
        let old_mute = guard.status(now).pending.unwrap().id();
        mute(&mut guard, now + 1);
        assert!(!guard.status(now + 1).output_eligible);
        guard.begin_epoch(now + 2, 8, config()).unwrap();
        let new_mute = guard.status(now + 2).pending.unwrap().id();
        assert_ne!(new_mute, old_mute);
        assert!(new_mute.generation() > old.id().generation());
        assert_eq!(
            guard.acknowledge_mute(
                now + 3,
                Ok(MuteReadback {
                    command: old_mute,
                    observed_ns: now + 3,
                    muted_mask: 15
                })
            ),
            Err(Error::WrongCommand)
        );
        assert_eq!(guard.status(now + 3).pending.unwrap().id(), new_mute);
        assert!(!guard.status(now + 3).output_eligible);
    }
}

#[test]
fn stale_apply_ack_cannot_authorize_a_new_epoch_or_new_command() {
    for new_epoch in [false, true] {
        let (mut guard, old) = armed();
        let Command::ApplyAndArm {
            id,
            decision,
            deadline_ns,
            ..
        } = old
        else {
            panic!()
        };
        let now = stamp(1).capture_completed_ns + 1;
        let new = if new_epoch {
            guard.begin_epoch(now, 8, config()).unwrap();
            mute(&mut guard, now);
            FeedbackStamp {
                epoch: 8,
                capture_started_ns: now,
                capture_completed_ns: now + PERIOD,
                ..stamp(1)
            }
        } else {
            stamp(2)
        };
        model(&mut guard, new);
        assert_eq!(
            guard.acknowledge_apply(
                new.capture_completed_ns,
                Ok(AttenuationReadback {
                    command: id,
                    observed_ns: new.capture_completed_ns,
                    attenuation_mb: decision.attenuation_mb
                }),
                Ok(TimerArmAck {
                    command: id,
                    observed_ns: new.capture_completed_ns,
                    deadline_ns
                })
            ),
            Err(Error::WrongCommand)
        );
        blocked(&mut guard, new.capture_completed_ns);
    }
}

#[test]
fn every_data_control_entry_checks_expiry_and_clock_regression_blocks() {
    for which in 0..5 {
        let (mut guard, _) = armed();
        let now = stamp(1).capture_completed_ns + WATCHDOG_NS;
        match which {
            0 => {
                guard.status(now);
            }
            1 => {
                assert_eq!(
                    guard.complete_feedback(now, stamp(2), SAMPLES),
                    Err(Error::Expired)
                );
            }
            2 => {
                assert_eq!(
                    guard.model_decision(now, Err(Error::ModelFailed)),
                    Err(Error::Expired)
                );
            }
            3 => {
                assert_eq!(
                    guard.acknowledge_apply(
                        now,
                        Err(Error::DriverFailed),
                        Err(Error::DriverFailed)
                    ),
                    Err(Error::Expired)
                );
            }
            _ => {
                guard.driver_failed(now);
            }
        }
        blocked(&mut guard, now);
    }
    let (mut guard, _) = armed();
    let now = stamp(1).capture_completed_ns;
    assert_eq!(guard.watchdog(now - 1), Err(Error::ClockReversed));
    blocked(&mut guard, now);
}

#[test]
fn same_epoch_cannot_reauthorize_after_failure_and_new_metadata_needs_fresh_epoch() {
    let (mut guard, _) = armed();
    let now = stamp(1).capture_completed_ns;
    guard.driver_failed(now);
    mute(&mut guard, now);
    assert_eq!(guard.begin_epoch(now, 7, config()), Err(Error::Epoch));
    let config2 = OwnerConfig::j413_48k([1400; 4], MINIMUM).unwrap();
    guard.begin_epoch(now, 8, config2).unwrap();
    mute(&mut guard, now);
    let stale_gains = FeedbackStamp {
        epoch: 8,
        capture_started_ns: now,
        capture_completed_ns: now + PERIOD,
        ..stamp(1)
    };
    assert_eq!(
        guard.complete_feedback(stale_gains.capture_completed_ns, stale_gains, SAMPLES),
        Err(Error::Provenance)
    );
}

#[test]
fn command_exhaustion_reserves_a_final_mute_and_never_wraps() {
    let (mut guard, _) = armed();
    guard.serial = u64::MAX - 1;
    let next = stamp(2);
    let now = next.capture_completed_ns;
    guard.complete_feedback(now, next, SAMPLES).unwrap();
    assert_eq!(
        guard.model_decision(now, ModelDecision::from_slice(next, &REDUCTIONS)),
        Err(Error::Exhausted)
    );
    blocked(&mut guard, now);
    assert_eq!(guard.status(now).pending.unwrap().id().serial(), u64::MAX);
    // Actual transport/readback completes later than command issue, including
    // after terminal exhaustion. It still must be able to prove mute.
    mute(&mut guard, now + 1);
    assert_eq!(guard.last_now, now + 1);
    assert!(guard.status(now + 1).mute_confirmed);
    assert!(!guard.status(now + 1).output_eligible);
    assert_eq!(
        guard.begin_epoch(now + 1, 8, config()),
        Err(Error::Exhausted)
    );
    assert_eq!(guard.serial, u64::MAX);
}

#[test]
fn terminal_mute_advances_time_only_for_matching_complete_monotonic_readback() {
    let (mut guard, old) = armed();
    guard.serial = u64::MAX - 1;
    let next = stamp(2);
    let now = next.capture_completed_ns;
    guard.complete_feedback(now, next, SAMPLES).unwrap();
    assert_eq!(
        guard.model_decision(now, ModelDecision::from_slice(next, &REDUCTIONS)),
        Err(Error::Exhausted)
    );
    let command = guard.status(now).pending.unwrap().id();

    // Ordinary timer/data/control calls remain permanently exhausted and do
    // not advance this exceptional actual-mute observation window.
    assert_eq!(guard.watchdog(now + 1), Err(Error::Exhausted));
    assert_eq!(
        guard.begin_epoch(now + 1, 8, config()),
        Err(Error::Exhausted)
    );
    assert_eq!(guard.last_now, now);
    assert_eq!(
        guard.acknowledge_mute(
            now - 1,
            Ok(MuteReadback {
                command,
                observed_ns: now - 1,
                muted_mask: 15
            })
        ),
        Err(Error::ClockReversed)
    );
    for readback in [
        MuteReadback {
            command: old.id(),
            observed_ns: now + 1,
            muted_mask: 15,
        },
        MuteReadback {
            command,
            observed_ns: now - 1,
            muted_mask: 15,
        },
        MuteReadback {
            command,
            observed_ns: now + 2,
            muted_mask: 15,
        },
        MuteReadback {
            command,
            observed_ns: now + 1,
            muted_mask: 7,
        },
    ] {
        assert!(guard.acknowledge_mute(now + 1, Ok(readback)).is_err());
        assert_eq!(guard.last_now, now);
        assert_eq!(guard.status(now + 1).pending.unwrap().id(), command);
        assert!(!guard.status(now + 1).mute_confirmed);
        assert!(!guard.status(now + 1).output_eligible);
    }
    guard
        .acknowledge_mute(
            now + 1,
            Ok(MuteReadback {
                command,
                observed_ns: now + 1,
                muted_mask: 15,
            }),
        )
        .unwrap();
    assert_eq!(guard.last_now, now + 1);
    assert!(guard.status(now + 1).mute_confirmed);
    assert!(!guard.status(now + 1).output_eligible);
    assert_eq!(
        guard.begin_epoch(now + 2, 8, config()),
        Err(Error::Exhausted)
    );
    assert_eq!(guard.serial, u64::MAX);
    assert!(guard.exhausted && !guard.authorized);
}
