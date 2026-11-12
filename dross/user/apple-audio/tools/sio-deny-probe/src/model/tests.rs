use super::*;
use crate::{CAPSULE, Fault, Probe, Stage, audit, capsule, descriptor_info, seed};
#[test]
fn exact_seed_capsule_and_channel_admission() {
    let text =
        b"@pci\n@descriptor\n@ready\ncpu 0\nboot-epoch 123\nprogram apple-sio-admac-deny-probe\n";
    assert_eq!(
        seed(text, &[4, 5, 6]).unwrap(),
        crate::Seed {
            descriptor: 5,
            ready: 6,
            boot_epoch: 123
        }
    );
    assert_eq!(capsule(CAPSULE, &[7]), Ok(7));
    assert_eq!(
        descriptor_info([
            2,
            (rights::READ | rights::WAIT | rights::TRANSFER) as u64,
            0,
            0,
            1,
            0
        ]),
        Ok(())
    );
    for handles in [
        &[][..],
        &[1][..],
        &[1, 1, 2][..],
        &[1, 2, 0][..],
        &[1, 2, 3, 4][..],
    ] {
        assert!(seed(text, handles).is_err());
    }
    for text in[b"\xff".as_slice(),b"@descriptor\n@ready\ncpu 1\nboot-epoch 1\nprogram apple-sio-admac-deny-probe\n",b"@descriptor\n@ready\ncpu 0\nboot-epoch 0\nprogram apple-sio-admac-deny-probe\n",b"@descriptor\n@ready\ncpu 0\nboot-epoch 1\nprogram other\n",b"@descriptor\n@ready\ncpu 0\nboot-epoch 1\nprogram apple-sio-admac-deny-probe\nprofile cpu\n"]{assert!(seed(text,&[5,6]).is_err());}
    for handles in [&[][..], &[0][..], &[7, 8][..]] {
        assert!(capsule(CAPSULE, handles).is_err());
    }
    for i in 0..CAPSULE.len() {
        let mut bytes = CAPSULE.to_vec();
        bytes[i] ^= 1;
        assert!(capsule(&bytes, &[7]).is_err());
    }
    for i in [0, 1, 2, 3, 5] {
        let mut info = [
            2,
            (rights::READ | rights::WAIT | rights::TRANSFER) as u64,
            0,
            0,
            0,
            0,
        ];
        info[i] ^= 1;
        assert!(descriptor_info(info).is_err());
    }
}
#[test]
fn successful_model_is_only_a_modeled_reply_and_sends_one_ready_after_full_audit() {
    let mut m = Model::new();
    let mut p = Probe::new();
    p.run(7, 8, &mut m).unwrap();
    assert_eq!(p.stage, Stage::Retained);
    assert!(p.ready_sent);
    assert_eq!(m.calls.last(), Some(&"ready"));
    assert_eq!(m.calls.iter().filter(|s| **s == "claim").count(), 1);
    assert_eq!(m.calls.iter().filter(|s| **s == "ready").count(), 1);
    assert_eq!(p.snapshot.unwrap().phase, 11);
    assert!(p.verified_ns < p.deadline_ns);
    let old = m.calls.len();
    assert_eq!(p.run(7, 8, &mut m), Err(Fault::Reused));
    assert_eq!(m.calls.len(), old);
}
#[test]
fn malformed_resource_kind_scope_size_rights_and_postclaim_transfer_refused() {
    let good = [
        8,
        (rights::READ | rights::WRITE | rights::TRANSFER) as u64,
        1,
        12,
        0,
        abi::SCOPE,
    ];
    for i in 0..6 {
        let mut m = Model::new();
        let mut p = Probe::new();
        let mut bad = good;
        bad[i] ^= 1;
        m.info_override = Some(bad);
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Metadata));
        assert!(!m.claimed);
        assert!(!p.ready_attempted);
    }
    let mut m = Model::new();
    let mut p = Probe::new();
    m.post_info_override = Some(good);
    assert_eq!(p.run(7, 8, &mut m), Err(Fault::Metadata));
    assert!(m.claimed);
    assert!(!p.ready_attempted);
}
#[test]
fn stale_zero_or_wrong_epoch_never_ready_or_retry() {
    for epoch in [0, 2, u64::MAX] {
        let mut m = Model::new();
        m.claim_epoch = epoch;
        let mut p = Probe::new();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Epoch));
        assert!(m.claimed);
        assert!(!m.calls.contains(&"query"));
        assert!(!p.ready_attempted);
    }
    let mut m = Model::new();
    m.stale = true;
    let mut p = Probe::new();
    assert_eq!(p.run(7, 8, &mut m), Err(Fault::Reply));
    assert!(p.snapshot.is_some());
    assert!(!p.ready_attempted);
}
#[test]
fn each_late_118_reply_keeps_claim_and_raw_reply_but_never_readies() {
    for action in ["claim", "advance", "query"] {
        let mut m = Model::new();
        m.late = Some(action);
        let mut p = Probe::new();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Late));
        assert!(m.claimed);
        assert!(!p.ready_attempted);
        if action == "query" {
            assert!(p.snapshot.is_some());
        }
        let calls = m.calls.len();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Reused));
        assert_eq!(m.calls.len(), calls);
    }
}
#[test]
fn failed_operations_preserve_custody_and_never_retry_or_close() {
    for action in ["clock", "info", "claim", "advance", "query", "ready"] {
        let mut m = Model::new();
        m.fail = Some(action);
        let mut p = Probe::new();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Kernel(Error::TimedOut)));
        assert!(!p.ready_sent);
        assert_eq!(p.ready_attempted, action == "ready");
        let calls = m.calls.len();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Reused));
        assert_eq!(m.calls.len(), calls);
        assert!(
            m.calls
                .iter()
                .all(|op| ["clock", "info", "claim", "advance", "query", "ready"].contains(op))
        );
    }
}
#[test]
fn every_other_word_and_all_three_expected_changes_are_audited_independently() {
    let before = image();
    let mut after = before;
    after[14] = 0x102;
    after[21] = 4;
    after[24] = 0;
    audit(&before, &after).unwrap();
    for word in 0..54 {
        let mut m = Model::new();
        m.mutation = Some((false, word, after[word] ^ 1));
        let mut p = Probe::new();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Image), "after{word}");
        assert!(!p.ready_attempted);
        let mut m = Model::new();
        m.mutation = Some((true, word, before[word] ^ 4));
        let mut p = Probe::new();
        assert!(p.run(7, 8, &mut m).is_err(), "before{word}");
        assert!(!p.ready_attempted);
    }
}
#[test]
fn malformed_metadata_error_irq_deadline_and_phase_are_not_success() {
    for change in [
        |s: &mut abi::Snapshot| s.version = 2,
        |s: &mut abi::Snapshot| s.scope = 0,
        |s: &mut abi::Snapshot| s.error = 1,
        |s: &mut abi::Snapshot| s.irq_seen = 1,
        |s: &mut abi::Snapshot| s.irq_at_ns = 1,
        |s: &mut abi::Snapshot| s.irq_source = 769,
        |s: &mut abi::Snapshot| s.irq_duplicate = 1,
        |s: &mut abi::Snapshot| s.deadline_ns += 1,
        |s: &mut abi::Snapshot| s.last_ns -= 1,
        |s: &mut abi::Snapshot| s.phase = 99,
        |s: &mut abi::Snapshot| s.attempted_store = 1,
    ] {
        let mut m = Model::new();
        m.extra = Some(change);
        let mut p = Probe::new();
        assert_eq!(p.run(7, 8, &mut m), Err(Fault::Reply));
        assert!(!p.ready_attempted);
    }
}

#[test]
fn bounded_wait_progress_never_becomes_an_unbounded_retry() {
    let mut model = Model::new();
    model.freeze_wait = true;
    let mut p = Probe::new();
    assert_eq!(p.run(7, 8, &mut model), Err(Fault::Steps));
    assert_eq!(p.advances, crate::MAX_ADVANCES);
    assert!(!p.ready_attempted);
    assert!(model.claimed);
    let calls = model.calls.len();
    assert_eq!(p.run(7, 8, &mut model), Err(Fault::Reused));
    assert_eq!(model.calls.len(), calls);
}

#[test]
fn every_inherited_error_mask_bit_is_refused_by_independent_probe() {
    for mask in (0..32).map(|bit| 1u32 << bit).chain([u32::MAX]) {
        let mut before=image();before[16]=mask;
        assert_eq!(crate::preimage(&before),Err(Fault::Image));
        let mut after=before;after[14]=0x102;after[21]=4;after[24]=0;
        assert_eq!(audit(&before,&after),Err(Fault::Image));
        let mut m=Model::new();
        m.extra=Some(|s| {if s.phase>=2 {s.before[16]=1;s.observed[16]=1;}});
        let mut p=Probe::new();
        assert_eq!(p.run(7,8,&mut m),Err(Fault::Image));
        assert!(!p.ready_attempted);assert!(!m.calls.contains(&"ready"));
    }
}
