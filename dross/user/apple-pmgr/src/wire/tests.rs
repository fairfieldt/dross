use super::*;
fn request() -> Request {
    Request {
        operation: Operation::EnsureOn,
        domain: Domain::I2c1,
        id: 9,
        deadline: 1_000_000_000,
    }
}

#[test]
fn private_endpoint_authority_is_not_in_request_bytes() {
    for domain in [Domain::I2c1, Domain::I2c3, Domain::PcieGp] {
        assert_eq!(
            Authority::Audio.permits(domain, Operation::EnsureOn),
            domain != Domain::PcieGp
        );
        assert_eq!(
            Authority::Wifi.permits(domain, Operation::EnsureOn),
            domain == Domain::PcieGp
        );
        assert!(!Authority::Observe.permits(domain, Operation::EnsureOn));
        assert!(Authority::Observe.permits(domain, Operation::ReadState));
    }
    assert!(Authority::Audio.permits(Domain::Gpio, Operation::ReadState));
    for domain in [Domain::AudioDma, Domain::Mca1, Domain::Mca2, Domain::Mca0] {
        assert!(Authority::Audio.permits(domain, Operation::EnsureOn));
        assert!(!Authority::Wifi.permits(domain, Operation::EnsureOn));
        assert!(!Authority::Observe.permits(domain, Operation::EnsureOn));
    }
    for authority in [Authority::Audio, Authority::Wifi, Authority::Observe] {
        assert!(!authority.permits(Domain::Gpio, Operation::EnsureOn));
    }
}

#[test]
fn exact_request_shape_and_finite_caller_deadline_are_required() {
    let b = request().encode().unwrap();
    assert_eq!(Request::decode(&b, 0, 1), Some(request()));
    assert_eq!(Request::decode(&b, 1, 1), None);
    assert_eq!(Request::decode(&b[..31], 0, 1), None);
    assert_eq!(Request::decode(&b, 0, request().deadline), None);
    for (i, value) in [(0, 0), (4, 2), (6, 8), (8, 0), (24, 1)] {
        let mut changed = b;
        changed[i] = value;
        assert_eq!(Request::decode(&changed, 0, 1), None);
    }
    let mut changed = b;
    changed[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(Request::decode(&changed, 0, 1), None);
}

#[test]
fn replies_bind_operation_domain_sequence_and_current_deadline() {
    let r = request();
    let reply = Reply {
        status: Status::Ok,
        observation: Some(Observation {
            raw: 255,
            measured_ns: 10,
            uncertain: false,
        }),
    };
    let b = reply.encode(r);
    assert_eq!(Reply::decode(&b, 0, r, 11), Some(reply));
    assert_eq!(Reply::decode(&b, 1, r, 11), None);
    assert_eq!(Reply::decode(&b[..39], 0, r, 11), None);
    assert_eq!(Reply::decode(&b, 0, r, r.deadline), None);
    for (i, value) in [(0, 0), (4, 0), (6, 1), (8, 10), (36, 1)] {
        let mut changed = b;
        changed[i] = value;
        assert_eq!(Reply::decode(&changed, 0, r, 11), None);
    }
}

#[test]
fn success_requires_real_observation_and_force_on_proof() {
    let r = request();
    for raw in [
        0,
        15,
        240,
        255 | (1 << 10),
        255 | (1 << 11),
        255 | (1 << 28),
        u32::MAX,
    ] {
        let b = Reply {
            status: Status::Ok,
            observation: Some(Observation {
                raw,
                measured_ns: 10,
                uncertain: false,
            }),
        }
        .encode(r);
        assert_eq!(Reply::decode(&b, 0, r, 11), None);
    }
    for observation in [
        None,
        Some(Observation {
            raw: 255,
            measured_ns: 12,
            uncertain: false,
        }),
        Some(Observation {
            raw: 255,
            measured_ns: 10,
            uncertain: true,
        }),
    ] {
        let b = Reply {
            status: Status::Ok,
            observation,
        }
        .encode(r);
        assert_eq!(Reply::decode(&b, 0, r, 11), None);
    }
}

#[test]
fn failure_never_carries_stale_state_and_uncertain_read_is_explicit() {
    let mut r = request();
    r.operation = Operation::ReadState;
    let observation = Observation {
        raw: 0x10,
        measured_ns: 10,
        uncertain: true,
    };
    let b = Reply {
        status: Status::Ok,
        observation: Some(observation),
    }
    .encode(r);
    assert!(
        Reply::decode(&b, 0, r, 11)
            .unwrap()
            .observation
            .unwrap()
            .uncertain
    );
    let bad = Reply {
        status: Status::Poisoned,
        observation: Some(observation),
    }
    .encode(r);
    assert_eq!(Reply::decode(&bad, 0, r, 11), None);
    let good = Reply {
        status: Status::Poisoned,
        observation: None,
    };
    assert_eq!(Reply::decode(&good.encode(r), 0, r, 11), Some(good));
}
