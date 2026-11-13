// SPDX-License-Identifier: GPL-2.0-only
//! Binding from actual owner completion metadata to the reused model.
use crate::{Error, Model, RATE, SPEAKERS};
use audiod::protection::{self as guard, FeedbackStamp, ModelDecision, OwnerConfig, Profile};

pub struct ProtectionModel {
    epoch: u64,
    config: OwnerConfig,
    last_sequence: Option<u64>,
    last_completed_ns: u64,
    model: Model,
    failed: bool,
}
impl ProtectionModel {
    pub fn j413(config: OwnerConfig, epoch: u64, now_ns: u64) -> Result<Self, Error> {
        if epoch == 0 {
            return Err(Error::Calibration);
        }
        Ok(Self {
            epoch,
            config,
            last_sequence: None,
            last_completed_ns: now_ns,
            model: Model::j413(config.amp_gain_mb(), now_ns)?,
            failed: false,
        })
    }
    /// No device operations are performed. The returned stamp is unchanged;
    /// owner readback and independent timer acknowledgment remain mandatory.
    pub fn decide(
        &mut self,
        now_ns: u64,
        stamp: FeedbackStamp,
        samples: &[i16],
    ) -> Result<ModelDecision, Error> {
        if self.failed {
            return Err(Error::ModelFailed);
        }
        // A caught upstream panic must not permit another decision.
        self.failed = true;
        if stamp.profile != Profile::J41348kS16
            || stamp.epoch != self.epoch
            || stamp.sequence == 0
            || self.last_sequence.is_none() && stamp.sequence != 1
            || self
                .last_sequence
                .is_some_and(|previous| previous.checked_add(1) != Some(stamp.sequence))
            || stamp.amp_gain_mb != self.config.amp_gain_mb()
            || stamp.rate_hz != RATE
            || stamp.channels != guard::CHANNELS
            || stamp.frames != guard::FRAMES
            || stamp.sample_bits != guard::SAMPLE_BITS
            || samples.len() != guard::SAMPLES
        {
            return Err(Error::Shape);
        }
        let duration = stamp
            .capture_completed_ns
            .checked_sub(stamp.capture_started_ns);
        let period_floor = crate::FRAMES as u64 * 1_000_000_000 / RATE as u64;
        let period_ceil = (crate::FRAMES as u64 * 1_000_000_000).div_ceil(RATE as u64);
        if stamp.capture_started_ns < self.last_completed_ns
            || self.last_sequence.is_some() && stamp.capture_started_ns != self.last_completed_ns
            || stamp.capture_started_ns >= stamp.capture_completed_ns
            || duration.is_none_or(|value| value < period_floor || value > period_ceil)
            || stamp.capture_completed_ns > now_ns
            || now_ns - stamp.capture_started_ns >= guard::WATCHDOG_NS
        {
            return Err(Error::Clock);
        }
        let gains = self
            .model
            .process(samples, stamp.rate_hz, stamp.capture_completed_ns)?;
        if gains
            .iter()
            .zip(self.config.minimum_mb())
            .any(|(&gain, minimum)| gain < minimum)
        {
            // Never weaken a required reduction to fit a codec's lower bound.
            return Err(Error::Calibration);
        }
        let decision = ModelDecision::from_slice(stamp, &gains).map_err(|_| Error::NonFinite)?;
        self.last_sequence = Some(stamp.sequence);
        self.last_completed_ns = stamp.capture_completed_ns;
        self.failed = false;
        Ok(decision)
    }
}

/// Production model and guard together, with explicit synthetic driver
/// observations. This is a CPU policy fixture, not a timer/amp implementation.
pub fn qualify_boundary() {
    use guard::{AttenuationReadback, Command, Guard, MuteReadback, TimerArmAck};
    let config = OwnerConfig::j413_48k([2200; SPEAKERS], [-10_000; SPEAKERS]).unwrap();
    let mut interlock = Guard::new(0, 7, config).unwrap();
    let mute = interlock.status(0).pending.unwrap();
    assert!(matches!(mute, Command::Mute { .. }));
    interlock
        .acknowledge_mute(
            1,
            Ok(MuteReadback {
                command: mute.id(),
                observed_ns: 1,
                muted_mask: 15,
            }),
        )
        .unwrap();
    let stamp = FeedbackStamp {
        profile: Profile::J41348kS16,
        epoch: 7,
        sequence: 1,
        capture_started_ns: 2,
        capture_completed_ns: 85_333_335,
        rate_hz: RATE,
        channels: guard::CHANNELS,
        frames: guard::FRAMES,
        sample_bits: guard::SAMPLE_BITS,
        amp_gain_mb: config.amp_gain_mb(),
    };
    let samples = vec![0; guard::SAMPLES];
    let mut model = ProtectionModel::j413(config, 7, 2).unwrap();
    let decision = model
        .decide(stamp.capture_completed_ns, stamp, &samples)
        .unwrap();
    assert_eq!(decision.stamp, stamp);
    assert!(decision.attenuation_mb.iter().all(|&gain| gain < 0));
    interlock
        .complete_feedback(stamp.capture_completed_ns, stamp, samples.len())
        .unwrap();
    interlock
        .model_decision(stamp.capture_completed_ns, Ok(decision))
        .unwrap();
    assert!(!interlock.status(stamp.capture_completed_ns).output_eligible);
    let command = interlock
        .status(stamp.capture_completed_ns)
        .pending
        .unwrap();
    let Command::ApplyAndArm { deadline_ns, .. } = command else {
        panic!("apply expected")
    };
    let at = stamp.capture_completed_ns + 2;
    // Synthetic readback of a50mB codec floor, following upstream Round::Floor.
    let observed_gains = decision.attenuation_mb.map(|mb| mb.div_euclid(50) * 50);
    interlock
        .acknowledge_apply(
            at,
            Ok(AttenuationReadback {
                command: command.id(),
                observed_ns: at - 1,
                attenuation_mb: observed_gains,
            }),
            Ok(TimerArmAck {
                command: command.id(),
                observed_ns: at,
                deadline_ns,
            }),
        )
        .unwrap();
    assert!(interlock.status(at).output_eligible);
    assert_eq!(
        interlock.status(at).deadline_ns,
        Some(stamp.capture_completed_ns + guard::WATCHDOG_NS)
    );
    assert!(interlock.watchdog(deadline_ns).is_err());
    assert!(!interlock.status(deadline_ns).output_eligible);
    assert!(!interlock.status(deadline_ns).mute_confirmed);
    assert!(matches!(
        interlock.status(deadline_ns).pending,
        Some(Command::Mute { .. })
    ));
    println!(
        "Native speaker boundary: actual Asahi model +owner guard, stamped decision, readback/timer gate and expiry PASS; synthetic observations only"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_and_owner_interlock_require_full_proofs() {
        qualify_boundary();
    }
    #[test]
    fn malformed_or_stale_model_input_never_produces_a_new_decision() {
        let config = OwnerConfig::j413_48k([2200; SPEAKERS], [-10_000; SPEAKERS]).unwrap();
        let samples = vec![0; guard::SAMPLES];
        let stamp = FeedbackStamp {
            profile: Profile::J41348kS16,
            epoch: 1,
            sequence: 1,
            capture_started_ns: 1,
            capture_completed_ns: 85_333_334,
            rate_hz: RATE,
            channels: guard::CHANNELS,
            frames: guard::FRAMES,
            sample_bits: guard::SAMPLE_BITS,
            amp_gain_mb: config.amp_gain_mb(),
        };
        for invalid in [
            FeedbackStamp { epoch: 2, ..stamp },
            FeedbackStamp {
                amp_gain_mb: [2300; SPEAKERS],
                ..stamp
            },
            FeedbackStamp {
                sequence: 0,
                ..stamp
            },
        ] {
            let mut model = ProtectionModel::j413(config, 1, 1).unwrap();
            assert!(
                model
                    .decide(stamp.capture_completed_ns, invalid, &samples)
                    .is_err()
            );
            assert_eq!(
                model.decide(stamp.capture_completed_ns, stamp, &samples),
                Err(Error::ModelFailed)
            );
        }
        let mut model = ProtectionModel::j413(config, 1, 1).unwrap();
        assert_eq!(
            model.decide(
                stamp.capture_completed_ns + guard::WATCHDOG_NS,
                stamp,
                &samples
            ),
            Err(Error::Clock)
        );
        let mut model = ProtectionModel::j413(config, 1, 1).unwrap();
        assert!(
            model
                .decide(stamp.capture_completed_ns, stamp, &samples)
                .is_ok()
        );
        assert!(
            model
                .decide(stamp.capture_completed_ns, stamp, &samples)
                .is_err()
        );
    }
    #[test]
    fn coverage_holes_and_impossible_capture_duration_latch_before_model_execution() {
        let config = OwnerConfig::j413_48k([2200; SPEAKERS], [-10_000; SPEAKERS]).unwrap();
        let samples = vec![0; guard::SAMPLES];
        let first = FeedbackStamp {
            profile: Profile::J41348kS16,
            epoch: 1,
            sequence: 1,
            capture_started_ns: 1,
            capture_completed_ns: 85_333_334,
            rate_hz: RATE,
            channels: guard::CHANNELS,
            frames: guard::FRAMES,
            sample_bits: guard::SAMPLE_BITS,
            amp_gain_mb: config.amp_gain_mb(),
        };
        for second in [
            FeedbackStamp {
                sequence: 2,
                capture_started_ns: first.capture_completed_ns + 100_000_000,
                capture_completed_ns: first.capture_completed_ns + 185_333_333,
                ..first
            },
            FeedbackStamp {
                sequence: 2,
                capture_started_ns: first.capture_completed_ns,
                capture_completed_ns: first.capture_completed_ns + 1,
                ..first
            },
        ] {
            let mut model = ProtectionModel::j413(config, 1, 1).unwrap();
            assert!(
                model
                    .decide(first.capture_completed_ns, first, &samples)
                    .is_ok()
            );
            assert_eq!(
                model.decide(second.capture_completed_ns, second, &samples),
                Err(Error::Clock)
            );
            let contiguous = FeedbackStamp {
                sequence: 2,
                capture_started_ns: first.capture_completed_ns,
                capture_completed_ns: first.capture_completed_ns + 85_333_333,
                ..first
            };
            assert_eq!(
                model.decide(contiguous.capture_completed_ns, contiguous, &samples),
                Err(Error::ModelFailed)
            );
        }
    }
}

impl apple_audio::feedback::Model for ProtectionModel {
    fn decide(
        &mut self,
        now: u64,
        stamp: FeedbackStamp,
        samples: &[i16],
    ) -> Result<ModelDecision, apple_audio::feedback::Error> {
        ProtectionModel::decide(self, now, stamp, samples)
            .map_err(|_| apple_audio::feedback::Error::Model)
    }
}

/// Supervisor-provisioned private service; modeled time only. No hardware
/// feedback stamp source or independent timer implementation is admitted.
pub fn modeled_service(
    config: OwnerConfig,
    epoch: u64,
    origin_ns: u64,
) -> Result<apple_audio::feedback::service::Service<ProtectionModel>, apple_audio::feedback::Error>
{
    let session = apple_audio::feedback::ModeledEpoch::new(epoch, origin_ns, config)?;
    let model = ProtectionModel::j413(config, epoch, origin_ns)
        .map_err(|_| apple_audio::feedback::Error::Model)?;
    Ok(apple_audio::feedback::service::Service::modeled(
        session, model,
    ))
}

#[cfg(target_os = "dross")]
pub fn qualify_ipc() {
    apple_audio::feedback::tests::qualify_native(|config, epoch, origin| {
        ProtectionModel::j413(config, epoch, origin).unwrap()
    });
    println!(
        "Audio feedback IPC: private channel, immutable RAM copy, RO and derived write denial, correlated Asahi decision, disconnect PASS; modeled timing only"
    );
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use apple_audio::{
        feedback::{ModeledEpoch, client::Client},
        periods::{BACKING_BYTES, Fifo, Layout},
    };
    struct Ram {
        read: usize,
    }
    impl Fifo for Ram {
        fn descriptor_ring(&mut self) -> Result<u32, ()> {
            Ok(0x100)
        }
        fn write_descriptor_word(&mut self, _: u32) -> Result<(), ()> {
            Ok(())
        }
        fn report_ring(&mut self) -> Result<u32, ()> {
            Ok(if self.read == 0 { 1 } else { 0x100 })
        }
        fn read_report_word(&mut self) -> Result<u32, ()> {
            self.read += 1;
            Ok(0)
        }
    }
    #[test]
    fn actual_model_over_private_bridge_keeps_stamp_and_gain_units() {
        let config = OwnerConfig::j413_48k([1850; 4], [-10000; 4]).unwrap();
        let epoch = ModeledEpoch::new(11, 0, config).unwrap();
        let mut client =
            Client::modeled(epoch, Layout::new(16384, BACKING_BYTES).unwrap()).unwrap();
        let mut ram = Ram { read: 0 };
        let now = 85_333_333;
        client.publish_one(&mut ram, now).unwrap();
        for chunk in 0..32 {
            client.chunk(chunk * 128, &vec![0; 128 * 8], now).unwrap();
        }
        let request = client.prepare(&mut ram, now).unwrap();
        let mut service = modeled_service(config, 11, 0).unwrap();
        let reply = service
            .process(&request.encode(), 1, client.samples(), || now)
            .unwrap();
        let decision = client.accept(&reply, 0, now).unwrap().0;
        assert_eq!(decision.stamp.amp_gain_mb, [1850; 4]);
        assert_eq!((decision.stamp.epoch, decision.stamp.sequence), (11, 1));
        assert!(decision.attenuation_mb.iter().all(|v| *v < 0));
    }
}
