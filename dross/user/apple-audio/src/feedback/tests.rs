// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use crate::periods::{self, Fifo, Layout};
use alloc::vec;
use client::Client;
use service::Service;

struct RamFifo {
    writes: usize,
    reads: usize,
}
impl Fifo for RamFifo {
    fn descriptor_ring(&mut self) -> Result<u32, ()> {
        Ok(0x100)
    }
    fn write_descriptor_word(&mut self, _: u32) -> Result<(), ()> {
        self.writes += 1;
        Ok(())
    }
    fn report_ring(&mut self) -> Result<u32, ()> {
        Ok(match self.writes / 4 - self.reads / 4 {
            0 => 0x100,
            4 => 0x200,
            n => n as u32,
        })
    }
    fn read_report_word(&mut self) -> Result<u32, ()> {
        self.reads += 1;
        Ok(0)
    }
}
fn config() -> OwnerConfig {
    OwnerConfig::j413_48k([1850; 4], [-10000; 4]).unwrap()
}
#[cfg(test)]
fn fixture() -> (Client, RamFifo, ModeledEpoch) {
    let epoch = ModeledEpoch::new(7, 0, config()).unwrap();
    (
        Client::modeled(epoch, Layout::new(16384, periods::BACKING_BYTES).unwrap()).unwrap(),
        RamFifo {
            writes: 0,
            reads: 0,
        },
        epoch,
    )
}
struct Fake;
impl Model for Fake {
    fn decide(&mut self, _: u64, stamp: FeedbackStamp, _: &[i16]) -> Result<ModelDecision, Error> {
        Ok(ModelDecision {
            stamp,
            attenuation_mb: [-500; 4],
        })
    }
}
#[cfg(test)]
fn request(client: &mut Client, io: &mut RamFifo, ordinal: usize) -> Request {
    let now = client.session_for_test(ordinal);
    client.publish_one(io, now).unwrap();
    for chunk in 0..16 {
        client
            .chunk(
                (ordinal * 4096 + chunk * 256) as u64,
                &vec![0; 256 * 8],
                now,
            )
            .unwrap();
    }
    client.prepare(io, now).unwrap()
}
#[cfg(test)]
impl Client {
    fn session_for_test(&self, ordinal: usize) -> u64 {
        (ordinal as u64 + 1) * 4096 * 1_000_000_000 / 48000
    }
}
#[test]
fn finite_ledger_and_chunked_roundtrip() {
    let (mut client, mut io, epoch) = fixture();
    let mut service = Service::modeled(epoch, Fake);
    for ordinal in 0..4 {
        let r = request(&mut client, &mut io, ordinal);
        let reply = service
            .process(&r.encode(), 1, client.samples(), || {
                r.stamp.capture_completed_ns
            })
            .unwrap();
        let decision = client
            .accept(&reply, 0, r.stamp.capture_completed_ns + 1)
            .unwrap();
        assert_eq!(decision.0.stamp, r.stamp);
    }
    assert_eq!(client.custody().counts(), (4, 4));
    assert!(client.publish_one(&mut io, 400_000_000).is_err());
    assert!(client.custody().retained().is_some());
}
#[test]
fn all_envelope_bytes_are_bound_and_partial_or_extra_messages_close() {
    let (mut c, mut io, e) = fixture();
    let r = request(&mut c, &mut io, 0);
    let bytes = r.encode();
    for index in 0..REQUEST_BYTES {
        let mut changed = bytes;
        changed[index] ^= 1;
        let mut s = Service::modeled(e, Fake);
        assert!(
            s.process(&changed, 1, c.samples(), || r.stamp.capture_completed_ns)
                .is_err(),
            "byte {index}"
        );
        assert_eq!(
            s.process(&bytes, 1, c.samples(), || r.stamp.capture_completed_ns),
            Err(Error::Closed)
        );
    }
    for len in 0..REQUEST_BYTES {
        assert!(
            Service::modeled(e, Fake)
                .process(&bytes[..len], 1, c.samples(), || r
                    .stamp
                    .capture_completed_ns)
                .is_err()
        );
    }
    let mut extra = bytes.to_vec();
    extra.push(0);
    assert!(
        Service::modeled(e, Fake)
            .process(&extra, 1, c.samples(), || r.stamp.capture_completed_ns)
            .is_err()
    );
    for count in [0, 2, 3, 16] {
        assert_eq!(
            Service::modeled(e, Fake)
                .process(&bytes, count, c.samples(), || r.stamp.capture_completed_ns),
            Err(Error::Capability)
        );
    }
}
#[test]
fn mutation_short_samples_and_replay_fail() {
    let (mut c, mut io, e) = fixture();
    let r = request(&mut c, &mut io, 0);
    let mut samples = c.samples().to_vec();
    samples[17] = 1;
    assert_eq!(
        Service::modeled(e, Fake)
            .process(&r.encode(), 1, &samples, || r.stamp.capture_completed_ns),
        Err(Error::Mutation)
    );
    assert_eq!(
        Service::modeled(e, Fake).process(&r.encode(), 1, &samples[..20], || r
            .stamp
            .capture_completed_ns),
        Err(Error::Shape)
    );
    let mut s = Service::modeled(e, Fake);
    s.process(&r.encode(), 1, c.samples(), || r.stamp.capture_completed_ns)
        .unwrap();
    assert!(
        s.process(&r.encode(), 1, c.samples(), || r.stamp.capture_completed_ns)
            .is_err()
    );
}
#[test]
fn future_expiry_and_model_overrun_fail() {
    let (mut c, mut io, e) = fixture();
    let r = request(&mut c, &mut io, 0);
    for at in [r.stamp.capture_completed_ns - 1, r.deadline, u64::MAX] {
        assert!(
            Service::modeled(e, Fake)
                .process(&r.encode(), 1, c.samples(), || at)
                .is_err()
        );
    }
    let mut clocks = [r.stamp.capture_completed_ns, r.deadline].into_iter();
    assert_eq!(
        Service::modeled(e, Fake).process(&r.encode(), 1, c.samples(), || clocks.next().unwrap()),
        Err(Error::Deadline)
    );
    let mut clocks = [
        r.stamp.capture_completed_ns + 1,
        r.stamp.capture_completed_ns,
    ]
    .into_iter();
    assert_eq!(
        Service::modeled(e, Fake).process(&r.encode(), 1, c.samples(), || clocks.next().unwrap()),
        Err(Error::Clock)
    );
    assert_eq!(c.check_deadline(r.deadline), Err(Error::Deadline));
    assert_eq!(c.check_deadline(r.deadline), Err(Error::Closed));
}
#[test]
fn gaps_backpressure_disconnect_and_reply_correlation_latch() {
    let (mut c, _, _) = fixture();
    assert_eq!(c.chunk(1, &[0; 8], 0), Err(Error::Sequence));
    let (mut c, mut io, _) = fixture();
    let r = request(&mut c, &mut io, 0);
    assert_eq!(
        c.chunk(4096, &[0; 8], r.stamp.capture_completed_ns),
        Err(Error::Busy)
    );
    let (mut c, mut io, e) = fixture();
    let r = request(&mut c, &mut io, 0);
    let reply = Service::modeled(e, Fake)
        .process(&r.encode(), 1, c.samples(), || r.stamp.capture_completed_ns)
        .unwrap();
    assert_eq!(
        c.accept(&reply, 1, r.stamp.capture_completed_ns),
        Err(Error::Capability)
    );
    for index in 0..REQUEST_BYTES {
        let (mut c, mut io, _) = fixture();
        let r = request(&mut c, &mut io, 0);
        let mut reply = reply;
        reply[index] ^= 1;
        assert_eq!(
            c.accept(&reply, 0, r.stamp.capture_completed_ns),
            Err(Error::Metadata)
        );
    }
    let (mut c, _, e) = fixture();
    c.disconnect();
    assert_eq!(c.chunk(0, &[0; 8], 0), Err(Error::Closed));
    let mut s = Service::modeled(e, Fake);
    s.disconnect();
    assert_eq!(s.process(&[], 0, &[], || 0), Err(Error::Closed));
}
#[test]
fn wrong_gain_epoch_and_overflow_are_rejected() {
    assert!(ModeledEpoch::new(0, 0, config()).is_err());
    assert!(ModeledEpoch::new(1, u64::MAX, config()).is_err());
    assert!(
        ModeledEpoch::new(1, 0, OwnerConfig::j413_48k([2200; 4], [-10000; 4]).unwrap()).is_err()
    );
}

/// Runs the actual channel/RO-memory path with ordinary RAM. Caller supplies
/// the real model, but all sample-clock timing and FIFO words remain modeled.
#[cfg(feature = "feedback-native")]
pub fn qualify_native<M: Model>(make: impl FnOnce(OwnerConfig, u64, u64) -> M) {
    use dross_rt::{owned, sys};
    // Synthetic epoch setup must work even when boot takes less than one
    // modeled capture block. Wait before constructing any request/deadline.
    dross_rt::thread::sleep_until(dross_rt::deadline::Deadline::at_monotonic_ns(86_000_000));
    let origin = sys::clock()
        .checked_sub(86_000_000)
        .expect("CPU fixture starts after 86ms");
    let epoch = ModeledEpoch::new(7, origin, config()).unwrap();
    let mut c =
        Client::modeled(epoch, Layout::new(16384, periods::BACKING_BYTES).unwrap()).unwrap();
    let mut io = RamFifo {
        writes: 0,
        reads: 0,
    };
    let mut s = Service::modeled(epoch, make(config(), 7, origin));
    c.publish_one(&mut io, sys::clock()).unwrap();
    c.chunk(0, &vec![0; guard::SAMPLES], sys::clock()).unwrap();
    let r = c.prepare(&mut io, sys::clock()).unwrap();
    let (owner, model) = owned::Channel::pair().unwrap();
    c.send(&owner, r).unwrap();
    s.serve_one(&model).unwrap();
    assert_eq!(c.receive(&owner).unwrap().0.stamp, r.stamp);
    let ro = native::freeze(&vec![0; guard::SAMPLES]).unwrap();
    assert_eq!(
        sys::vm_map(
            ro.as_handle().as_raw(),
            0,
            MODEL_BYTES as u64,
            0,
            dross_abi::vm::READ | dross_abi::vm::WRITE
        ),
        Err(dross_rt::Error::AccessDenied)
    );
    let map = ro.map(0, MODEL_BYTES as u64, dross_abi::vm::READ).unwrap();
    let (derived, offset, size) = sys::vm_memory(map.address()).unwrap();
    assert_eq!((offset, size), (0, MODEL_BYTES as u64));
    assert_eq!(
        sys::vm_map(
            derived,
            0,
            MODEL_BYTES as u64,
            0,
            dross_abi::vm::READ | dross_abi::vm::WRITE
        ),
        Err(dross_rt::Error::AccessDenied)
    );
    sys::close(derived).unwrap();
    map.unmap().unwrap();
    // Changed copied RAM must fail digest validation over a real message.
    let (owner, model) = owned::Channel::pair().unwrap();
    let mut changed = vec![0; guard::SAMPLES];
    changed[0] = 1;
    let mut message = owned::Message::try_from_bytes(&r.encode()).unwrap();
    message
        .try_push_handle(native::freeze(&changed).unwrap().into_untyped())
        .unwrap();
    owner.try_send(message).unwrap();
    assert_eq!(
        Service::modeled(epoch, Fake).serve_one(&model),
        Err(Error::Mutation)
    );
    // Exact attachment count and RAM permissions are enforced by the receiver.
    for count in [0, 2] {
        let (owner, model) = owned::Channel::pair().unwrap();
        let mut message = owned::Message::try_from_bytes(&r.encode()).unwrap();
        for _ in 0..count {
            message
                .try_push_handle(native::freeze(&changed).unwrap().into_untyped())
                .unwrap();
        }
        owner.try_send(message).unwrap();
        assert_eq!(
            Service::modeled(epoch, Fake).serve_one(&model),
            Err(Error::Capability)
        );
    }
    let (owner, model) = owned::Channel::pair().unwrap();
    let mut message = owned::Message::try_from_bytes(&r.encode()).unwrap();
    message
        .try_push_handle(
            owned::Memory::create(
                MODEL_BYTES as u64,
                dross_abi::vm::READ | dross_abi::vm::WRITE,
            )
            .unwrap()
            .into_untyped(),
        )
        .unwrap();
    owner.try_send(message).unwrap();
    assert_eq!(
        Service::modeled(epoch, Fake).serve_one(&model),
        Err(Error::Capability)
    );
    let (owner, model) = owned::Channel::pair().unwrap();
    owner
        .try_send(owned::Message::try_from_bytes(&r.encode()[..REQUEST_BYTES - 1]).unwrap())
        .unwrap();
    assert!(Service::modeled(epoch, Fake).serve_one(&model).is_err());
    let (owner, model) = owned::Channel::pair().unwrap();
    drop(owner);
    assert!(Service::modeled(epoch, Fake).serve_one(&model).is_err());
    let ready = || {
        let origin = sys::clock() - 86_000_000;
        let epoch = ModeledEpoch::new(7, origin, config()).unwrap();
        let mut c =
            Client::modeled(epoch, Layout::new(16384, periods::BACKING_BYTES).unwrap()).unwrap();
        let mut io = RamFifo {
            writes: 0,
            reads: 0,
        };
        c.publish_one(&mut io, sys::clock()).unwrap();
        c.chunk(0, &vec![0; guard::SAMPLES], sys::clock()).unwrap();
        let r = c.prepare(&mut io, sys::clock()).unwrap();
        (c, r)
    };
    // One outstanding immutable block, even before the first reply arrives.
    let (mut c, r) = ready();
    let (owner, _model) = owned::Channel::pair().unwrap();
    c.send(&owner, r).unwrap();
    assert_eq!(c.send(&owner, r), Err(Error::Busy));
    assert_eq!(c.check_deadline(sys::clock()), Err(Error::Closed));
    // Kernel channel saturation is a terminal error, never a retry loop.
    let (owner, _model) = owned::Channel::pair().unwrap();
    let mut full = false;
    for _ in 0..1024 {
        if let Err(e) = owner.try_send(owned::Message::try_from_bytes(b"occupied").unwrap()) {
            assert_eq!(e.error, dross_rt::Error::ShouldWait);
            full = true;
            break;
        }
    }
    assert!(full);
    let (mut c, r) = ready();
    assert_eq!(c.send(&owner, r), Err(Error::Busy));
    // No service progress: the owner's actual native receive has a deadline.
    let (mut c, r) = ready();
    let (owner, _model) = owned::Channel::pair().unwrap();
    c.send(&owner, r).unwrap();
    assert_eq!(c.receive(&owner), Err(Error::Deadline));
    assert!(sys::clock() >= r.deadline);
    assert_eq!(c.check_deadline(sys::clock()), Err(Error::Closed));
}

#[test]
fn model_failure_wrong_decision_and_panic_close_the_service() {
    struct Bad(u8);
    impl Model for Bad {
        fn decide(
            &mut self,
            _: u64,
            mut stamp: FeedbackStamp,
            _: &[i16],
        ) -> Result<ModelDecision, Error> {
            match self.0 {
                0 => Err(Error::Model),
                1 => {
                    stamp.epoch += 1;
                    Ok(ModelDecision {
                        stamp,
                        attenuation_mb: [-500; 4],
                    })
                }
                2 => Ok(ModelDecision {
                    stamp,
                    attenuation_mb: [1; 4],
                }),
                3 => Ok(ModelDecision {
                    stamp,
                    attenuation_mb: [-10001; 4],
                }),
                _ => panic!("modeled service panic"),
            }
        }
    }
    let (mut c, mut io, e) = fixture();
    let r = request(&mut c, &mut io, 0);
    for mode in 0..4 {
        let mut s = Service::modeled(e, Bad(mode));
        assert_eq!(
            s.process(&r.encode(), 1, c.samples(), || r.stamp.capture_completed_ns),
            Err(Error::Model)
        );
        assert_eq!(
            s.process(&r.encode(), 1, c.samples(), || r.stamp.capture_completed_ns),
            Err(Error::Closed)
        );
    }
    let mut s = Service::modeled(e, Bad(4));
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.process(
            &r.encode(),
            1,
            c.samples(),
            || r.stamp.capture_completed_ns
        )))
        .is_err()
    );
    assert_eq!(
        s.process(&r.encode(), 1, c.samples(), || r.stamp.capture_completed_ns),
        Err(Error::Closed)
    );
}

#[test]
fn immutable_chunk_copy_partial_reply_and_invalid_reduction() {
    let (mut c, mut io, e) = fixture();
    let now = 85_333_333;
    c.publish_one(&mut io, now).unwrap();
    let mut source = vec![0; guard::SAMPLES];
    c.chunk(0, &source, now).unwrap();
    source[0] = 17;
    assert_eq!(c.samples()[0], 0);
    let r = c.prepare(&mut io, now).unwrap();
    let reply = Service::modeled(e, Fake)
        .process(&r.encode(), 1, c.samples(), || now)
        .unwrap();
    for len in 0..REPLY_BYTES {
        let (mut c, mut io, _) = fixture();
        request(&mut c, &mut io, 0);
        assert_eq!(c.accept(&reply[..len], 0, now), Err(Error::Metadata));
        assert!(c.custody().retained().is_some());
    }
    for gain in [1, -10001] {
        let (mut c, mut io, _) = fixture();
        request(&mut c, &mut io, 0);
        let mut reply = reply;
        reply[REQUEST_BYTES..REQUEST_BYTES + 4].copy_from_slice(&i32::to_le_bytes(gain));
        assert_eq!(c.accept(&reply, 0, now), Err(Error::Model));
    }
}
#[test]
fn setup_round_trips_and_refuses_handles_shape_and_gain_bounds() {
    let b = encode_setup(9, 1_000, config());
    assert_eq!(decode_setup(&b, 0).unwrap(), (9, 1_000, config()));
    assert!(decode_setup(&b, 1).is_err());
    assert!(decode_setup(&b[..47], 0).is_err());
    let mut epoch_zero = b;
    epoch_zero[8..16].copy_from_slice(&0u64.to_le_bytes());
    assert!(decode_setup(&epoch_zero, 0).is_err());
    let mut hot = b;
    hot[24..28].copy_from_slice(&2100i32.to_le_bytes());
    assert!(decode_setup(&hot, 0).is_err());
}
