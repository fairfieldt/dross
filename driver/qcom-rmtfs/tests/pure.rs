use qcom_rmtfs::{
    Error,
    image::Images,
    model::Model,
    plan::{BUFFER_BYTES, Geometry, IMAGE_LIMIT, Plan},
    wire::{self, Direction, Entry, Operation, Path},
};
use wcn3990::{
    qmi::{Builder, Kind, Message},
    qrtr::Address,
};
fn peer() -> Address {
    Address { node: 0, port: 9 }
}
fn geometry() -> Geometry {
    Geometry::new(0x90001000).unwrap()
}
fn baselines() -> [Vec<u8>; 4] {
    core::array::from_fn(|n| (0..1024).map(|i| ((i + n) % 251) as u8).collect())
}
fn model() -> Model {
    Model::new(peer(), geometry(), Images::new(baselines()).unwrap()).unwrap()
}
fn request(tx: u16, id: u16, fields: &[(u8, &[u8])]) -> Vec<u8> {
    let mut q = Builder::new(Kind::Request, tx, id);
    for (t, b) in fields {
        q.field(*t, b).unwrap()
    }
    q.finish()
}
fn open(tx: u16, path: Path) -> Vec<u8> {
    request(tx, 1, &[(1, path.name())])
}
fn io(tx: u16, id: u32, write: bool, entries: &[Entry], force: bool) -> Vec<u8> {
    let mut e = vec![entries.len() as u8];
    for x in entries {
        for w in [x.sector, x.address, x.sectors] {
            e.extend(w.to_le_bytes())
        }
    }
    request(tx, 3, &[(1, &id.to_le_bytes()), (2, &[write as u8]), (3, &e), (4, &[force as u8])])
}
fn execute(m: &mut Model, b: &[u8], shared: &mut [u8]) -> Vec<u8> {
    let p = m.prepare(peer(), b, shared).unwrap();
    let c = m.commit(p, shared).unwrap();
    let out = c.bytes().to_vec();
    m.sent(c.ticket()).unwrap();
    out
}
#[test]
fn parses_exact_iovec_limit_and_rejects_bad_envelopes() {
    let entries = vec![Entry { sector: 0, address: geometry().base(), sectors: 1 }; 255];
    let b = io(1, 1, false, &entries, true);
    assert_eq!(b.len(), 3086);
    let q = wire::parse(&b).unwrap();
    match q.operation {
        Operation::Io { entries, direction, force, .. } => {
            assert_eq!(entries.len(), 255);
            assert_eq!(direction, Direction::Read);
            assert!(force)
        }
        _ => panic!(),
    };
    let mut cases = vec![
        vec![],
        vec![0; 3087],
        request(1, 1, &[(1, b"")]),
        request(1, 1, &[(1, &[b'a'; 256])]),
        request(1, 1, &[(1, b"bad\0path")]),
        request(1, 1, &[(1, Path::Fs1.name()), (2, b"x")]),
        request(1, 2, &[]),
        request(1, 5, &[]),
    ];
    let valid = open(1, Path::Fs1);
    let mut bad = valid.clone();
    bad[0] = 4;
    cases.push(bad);
    let mut bad = valid.clone();
    bad.pop();
    cases.push(bad);
    let mut bad = valid.clone();
    bad.extend_from_slice(&valid[7..]);
    let n = (bad.len() - 7) as u16;
    bad[5..7].copy_from_slice(&n.to_le_bytes());
    cases.push(bad);
    for b in cases {
        assert!(wire::parse(&b).is_err())
    }
}
#[test]
fn geometry_absolute_offsets_overflow_total_and_zero_bounds() {
    assert!(Geometry::new(0).is_err());
    assert!(Geometry::new(BUFFER_BYTES as u64 - 4096).is_err());
    assert!(Geometry::new(0x90001001).is_err());
    assert!(Geometry::new((1u64 << 32) - BUFFER_BYTES as u64 + 4096).is_err());
    let g = geometry();
    assert_eq!(g.offset(g.base() + BUFFER_BYTES as u32 - 512, 512).unwrap(), BUFFER_BYTES - 512);
    // Region-relative offsets, as the phone's modem sends them.
    assert_eq!(g.offset(0x200, 512).unwrap(), 0x200);
    assert_eq!(g.offset(0, 512).unwrap(), 0);
    assert_eq!(g.offset(BUFFER_BYTES as u32 - 512, 512).unwrap(), BUFFER_BYTES - 512);
    assert!(g.offset(BUFFER_BYTES as u32 - 511, 512).is_err());
    assert!(g.offset(BUFFER_BYTES as u32, 512).is_err());
    for e in [
        Entry { sector: u32::MAX, address: g.base(), sectors: 1 },
        Entry { sector: 0, address: g.base() - 1, sectors: 1 },
        Entry { sector: 0, address: g.base() + BUFFER_BYTES as u32 - 511, sectors: 1 },
        Entry { sector: 0, address: g.base(), sectors: u32::MAX },
        Entry { sector: 0, address: g.base(), sectors: 0 },
    ] {
        assert!(Plan::new(g, &[e], false).is_err())
    }
    assert!(Plan::new(g, &vec![Entry { sector: 0, address: g.base(), sectors: 17 }; 255], false).is_err());
    let last = Entry { sector: (IMAGE_LIMIT / 512 - 1) as u32, address: g.base(), sectors: 1 };
    assert!(Plan::new(g, &[last], false).is_ok());
    assert!(Plan::new(g, &[last], true).is_err());
    assert_eq!(Plan::new(g, &[], false).unwrap().bytes(), 0);
}
#[test]
fn rfsa_only_client1_nonzero_fixed_interior_and_exact_wire() {
    for n in [1, 4096, BUFFER_BYTES as u32] {
        let b = request(0x1234, 0x23, &[(1, &1u32.to_le_bytes()), (2, &n.to_le_bytes())]);
        assert_eq!(b.len(), 21);
        let r = wire::parse_rfsa(&b).unwrap();
        let out = geometry().rfsa(r).unwrap();
        assert_eq!(out.len(), 25);
        let q = Message::parse(&out).unwrap();
        q.status().unwrap();
        assert_eq!(q.transaction, 0x1234);
        assert_eq!(q.required(16).unwrap(), &0x90001000u64.to_le_bytes());
    }
    for (id, size) in [(0u32, 1u32), (2, 1), (1, 0), (1, BUFFER_BYTES as u32 + 1)] {
        let r = wire::parse_rfsa(&request(1, 0x23, &[(1, &id.to_le_bytes()), (2, &size.to_le_bytes())])).unwrap();
        assert!(geometry().rfsa(r).is_err())
    }
}
#[test]
fn overlay_is_zero_filled_and_never_mutates_before_commit() {
    let mut m = model();
    let mut shared = vec![0x73; BUFFER_BYTES];
    let out = execute(&mut m, &open(1, Path::Fs1), &mut shared);
    assert_eq!(Message::parse(&out).unwrap().required(16).unwrap(), &1u32.to_le_bytes());
    let b = io(2, 1, true, &[Entry { sector: 4, address: geometry().base(), sectors: 1 }], true);
    let p = m.prepare(peer(), &b, &shared).unwrap();
    let mut before = [9; 1536];
    m.read_image(Path::Fs1, 1024, &mut before).unwrap();
    assert_eq!(before, [0; 1536]);
    assert_eq!(m.committed_writes(), 0);
    let c = m.commit(p, &mut shared).unwrap();
    assert_eq!(m.committed_writes(), 1);
    let mut after = [9; 1536];
    m.read_image(Path::Fs1, 1024, &mut after).unwrap();
    assert_eq!(&after[..1024], &[0; 1024]);
    assert_eq!(&after[1024..], &[0x73; 512]);
    assert!(m.prepare(peer(), &open(3, Path::Fs2), &shared).is_err());
    m.sent(c.ticket()).unwrap();
}
#[test]
fn invalid_late_vector_has_zero_effects_and_read_commit_precedes_response() {
    let mut m = model();
    let mut shared = vec![0x5a; BUFFER_BYTES];
    execute(&mut m, &open(1, Path::Fs1), &mut shared);
    let bad = io(
        2,
        1,
        true,
        &[
            Entry { sector: 0, address: geometry().base(), sectors: 1 },
            Entry { sector: 0, address: geometry().base() - 1, sectors: 1 },
        ],
        false,
    );
    assert!(m.prepare(peer(), &bad, &shared).is_err());
    assert_eq!(m.committed_writes(), 0);
    let b = io(2, 1, false, &[Entry { sector: 0, address: geometry().base() + 512, sectors: 2 }], false);
    let p = m.prepare(peer(), &b, &shared).unwrap();
    assert_eq!(&shared[512..1536], &[0x5a; 1024]);
    let c = m.commit(p, &mut shared).unwrap();
    assert_eq!(&shared[512..1536], &baselines()[0]);
    Message::parse(c.bytes()).unwrap().status().unwrap();
    m.sent(c.ticket()).unwrap();
}
#[test]
fn known_duplicate_does_not_repeat_write_and_old_generation_never_reappears() {
    let mut m = model();
    let mut shared = vec![0x37; BUFFER_BYTES];
    execute(&mut m, &open(1, Path::Fs1), &mut shared);
    let b = io(2, 1, true, &[Entry { sector: 0, address: geometry().base(), sectors: 1 }], false);
    execute(&mut m, &b, &mut shared);
    shared.fill(0x88);
    execute(&mut m, &b, &mut shared);
    assert_eq!(m.committed_writes(), 1);
    let mut image = [0; 512];
    m.read_image(Path::Fs1, 0, &mut image).unwrap();
    assert_eq!(image, [0x37; 512]);
    execute(&mut m, &request(3, 2, &[(1, &1u32.to_le_bytes())]), &mut shared);
    let c = execute(&mut m, &open(4, Path::Fs1), &mut shared);
    assert_eq!(Message::parse(&c).unwrap().required(16).unwrap(), &2u32.to_le_bytes());
    assert!(m.prepare(peer(), &io(5, 1, false, &[], false), &shared).is_err());
    assert!(m.prepare(peer(), &open(1, Path::Fs1), &shared).is_err());
}
#[test]
fn duplicate_read_restores_retained_bytes_and_retired_transactions_fail() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    execute(&mut m, &open(1, Path::Fs1), &mut shared);
    let b = io(2, 1, false, &[Entry { sector: 0, address: geometry().base(), sectors: 1 }], false);
    execute(&mut m, &b, &mut shared);
    shared[..512].fill(7);
    execute(&mut m, &b, &mut shared);
    assert_eq!(&shared[..512], &baselines()[0][..512]);
    execute(&mut m, &request(3, 4, &[(1, &1u32.to_le_bytes()), (2, &4096u32.to_le_bytes())]), &mut shared);
    assert!(m.prepare(peer(), &b, &shared).is_err())
}
#[test]
fn wrong_peer_collision_stale_receipt_and_uncertainty_fail_closed() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let b = open(1, Path::Fs1);
    assert!(m.prepare(Address { node: 1, port: 9 }, &b, &shared).is_err());
    assert!(m.prepare(Address { node: 0, port: 0 }, &b, &shared).is_err());
    let p = m.prepare(peer(), &b, &shared).unwrap();
    let stale = p.ticket();
    assert!(m.sent(stale).is_err());
    let c = m.commit(p, &mut shared).unwrap();
    m.sent(c.ticket()).unwrap();
    assert!(m.prepare(peer(), &open(1, Path::Fs2), &shared).is_err());
    let p = m.prepare(peer(), &open(2, Path::Fs2), &shared).unwrap();
    let c = m.commit(p, &mut shared).unwrap();
    assert!(m.sent(stale).is_err());
    m.quarantine();
    assert_eq!(m.sent(c.ticket()), Err(Error::Uncertain));
    assert!(matches!(m.prepare(peer(), &b, &shared), Err(Error::Uncertain)));
}
#[test]
fn unknown_backing_is_real_failure_and_caller_capacity_never_recycles() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let out = execute(&mut m, &request(0, 1, &[(1, b"/boot/modem_fsg_oem_1")]), &mut shared);
    assert_eq!(Message::parse(&out).unwrap().status(), Err(wcn3990::Error::Remote { result: 1, error: 1 }));
    for i in 0..10 {
        let txn = 1 + i * 2;
        let out = execute(&mut m, &open(txn, Path::Fs1), &mut shared);
        assert_eq!(Message::parse(&out).unwrap().required(16).unwrap(), &(u32::from(i) + 1).to_le_bytes());
        execute(&mut m, &request(txn + 1, 2, &[(1, &(u32::from(i) + 1).to_le_bytes())]), &mut shared);
    }
    assert!(matches!(m.prepare(peer(), &open(30, Path::Fs1), &shared), Err(Error::Busy)));
}

#[test]
fn unrelated_models_cannot_exchange_prepared_operations_or_receipts() {
    let mut a = model();
    let mut b = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let pa = a.prepare(peer(), &open(1, Path::Fs1), &shared).unwrap();
    let pb = b.prepare(peer(), &open(1, Path::Fs2), &shared).unwrap();
    // Both are Prepared with the same serial: only the model identity differs.
    assert!(matches!(a.commit(pb, &mut shared), Err(Error::Correlation)));
    let ca = a.commit(pa, &mut shared).unwrap();
    a.sent(ca.ticket()).unwrap();
    assert!(a.prepare(peer(), &io(2, 2, false, &[], false), &shared).is_err());
    b.quarantine();
    let pa = a.prepare(peer(), &open(2, Path::Fs2), &shared).unwrap();
    let ca = a.commit(pa, &mut shared).unwrap();
    let mut c = model();
    execute(&mut c, &open(1, Path::Fs1), &mut shared);
    let pc = c.prepare(peer(), &open(2, Path::Fs2), &shared).unwrap();
    let cc = c.commit(pc, &mut shared).unwrap();
    // Both are Publishing at serial 2; a foreign receipt cannot make progress.
    assert_eq!(a.sent(cc.ticket()), Err(Error::Correlation));
    a.sent(ca.ticket()).unwrap();
    c.sent(cc.ticket()).unwrap();
}
#[test]
fn overlapping_vectors_keep_source_order_and_last_write_wins() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    execute(&mut m, &open(1, Path::Fs1), &mut shared);
    shared[..512].fill(0x11);
    shared[512..1024].fill(0x22);
    let es = [
        Entry { sector: 0, address: geometry().base(), sectors: 1 },
        Entry { sector: 0, address: geometry().base() + 512, sectors: 1 },
    ];
    execute(&mut m, &io(2, 1, true, &es, false), &mut shared);
    let mut image = [0; 512];
    m.read_image(Path::Fs1, 0, &mut image).unwrap();
    assert_eq!(image, [0x22; 512]);
    let es = [
        Entry { sector: 1, address: geometry().base(), sectors: 1 },
        Entry { sector: 0, address: geometry().base(), sectors: 1 },
    ];
    execute(&mut m, &io(3, 1, false, &es, false), &mut shared);
    assert_eq!(&shared[..512], &[0x22; 512]);
}
#[test]
fn duplicate_budget_and_excess_vector_count_refuse_without_effects() {
    assert!(
        Plan::new(geometry(), &vec![Entry { sector: 0, address: geometry().base(), sectors: 1 }; 256], false).is_err()
    );
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let req = open(1, Path::Fs1);
    for _ in 0..4 {
        execute(&mut m, &req, &mut shared);
    }
    assert!(matches!(m.prepare(peer(), &req, &shared), Err(Error::Busy)));
    assert_eq!(m.committed_writes(), 0);
}

fn execute_from(m: &mut Model, from: Address, b: &[u8], shared: &mut [u8]) -> Vec<u8> {
    let p = m.prepare(from, b, shared).unwrap();
    let c = m.commit(p, shared).unwrap();
    let out = c.bytes().to_vec();
    m.sent(c.ticket()).unwrap();
    out
}
fn caller_id(out: &[u8]) -> u32 {
    u32::from_le_bytes(Message::parse(out).unwrap().required(16).unwrap().try_into().unwrap())
}
/// The phone's modem sent its second OPEN, transaction 1, from port 10 after
/// port 9's (results/oneplus-6/port-20261111/rfsa-files-2).
#[test]
fn second_port_shares_node_handles_with_its_own_transactions() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let other = Address { node: 0, port: 10 };
    let fs1 = caller_id(&execute(&mut m, &open(1, Path::Fs1), &mut shared));
    assert_eq!(caller_id(&execute_from(&mut m, other, &open(1, Path::Fs1), &mut shared)), fs1);
    let fs2 = caller_id(&execute_from(&mut m, other, &open(2, Path::Fs2), &mut shared));
    assert_ne!(fs2, fs1);
    // Each port replays only its own last request.
    assert_eq!(execute_from(&mut m, other, &open(2, Path::Fs2), &mut shared), {
        let mut n = model();
        let mut z = vec![0; BUFFER_BYTES];
        execute(&mut n, &open(1, Path::Fs1), &mut z);
        execute(&mut n, &open(2, Path::Fs2), &mut z)
    });
    assert!(m.prepare(peer(), &open(1, Path::Fs2), &shared).is_err());
    assert!(m.prepare(other, &open(1, Path::Fs1), &shared).is_err());
    // Handles opened on one port serve I/O from another on the same node.
    let entry = Entry { sector: 0, address: 0x90001000, sectors: 1 };
    let out = execute_from(&mut m, peer(), &io(2, fs2, false, &[entry], false), &mut shared);
    assert_eq!(Message::parse(&out).unwrap().status(), Ok(()));
    assert_eq!(&shared[..512], &baselines()[1][..512]);
}
/// The phone's modem used a new port for nearly every request (rfsa-files-10).
#[test]
fn least_recently_used_port_is_forgotten_and_foreign_nodes_refused() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let at = |port| Address { node: 0, port };
    for port in 9..19 {
        execute_from(&mut m, at(port), &open(1, Path::Fs1), &mut shared);
    }
    // Port 9 is used again, so port 10 is now the least recently used.
    execute_from(&mut m, at(9), &open(2, Path::Fs2), &mut shared);
    execute_from(&mut m, at(19), &open(1, Path::Fs1), &mut shared);
    // Port 10's history is gone: a different transaction 1 is accepted there,
    // but not on port 11, which is still remembered.
    assert!(m.prepare(at(11), &open(1, Path::Fs2), &shared).is_err());
    execute_from(&mut m, at(10), &open(1, Path::Fs2), &mut shared);
    // Port 9, still remembered, refuses a different request under a used number.
    assert!(m.prepare(at(9), &open(2, Path::Fs1), &shared).is_err());
    assert!(matches!(m.prepare(Address { node: 5, port: 9 }, &open(3, Path::Fs1), &shared), Err(Error::Correlation)));
}

/// An ALLOC_BUFF the 2 MiB region cannot hold gets a QMI error, as from
/// linux-msm/rmtfs, and the session keeps serving.
#[test]
fn oversized_allocation_is_answered_with_an_error_and_service_continues() {
    let mut m = model();
    let mut shared = vec![0; BUFFER_BYTES];
    let id = caller_id(&execute(&mut m, &open(1, Path::Fs1), &mut shared));
    let alloc = |tx: u16, bytes: u32| request(tx, 4, &[(1, &id.to_le_bytes()), (2, &bytes.to_le_bytes())]);
    let out = execute(&mut m, &alloc(2, BUFFER_BYTES as u32 + 1), &mut shared);
    let reply = Message::parse(&out).unwrap();
    assert_eq!(reply.status(), Err(wcn3990::Error::Remote { result: 1, error: 1 }));
    assert!(reply.required(16).is_err());
    assert_eq!(m.refused_alloc(), Some(BUFFER_BYTES as u32 + 1));
    for (tx, bytes) in [(3, 0), (4, BUFFER_BYTES as u32)] {
        let out = execute(&mut m, &alloc(tx, bytes), &mut shared);
        assert_eq!(Message::parse(&out).unwrap().required(16).unwrap(), &0x90001000u64.to_le_bytes());
    }
    assert!(matches!(m.prepare(peer(), &alloc(5, 4096), &shared), Ok(_)));
}

/// The modem service's handoff (5.3): a model saved between requests and loaded in the next run keeps its open
/// handles, what was written and each port's transaction history.
#[test]
fn a_model_saved_between_requests_resumes_handles_writes_and_history() {
    let mut m = model();
    let mut shared = vec![0x5a; BUFFER_BYTES];
    let fs1 = caller_id(&execute(&mut m, &open(1, Path::Fs1), &mut shared));
    let write = io(2, fs1, true, &[Entry { sector: 3, address: geometry().base(), sectors: 1 }], true);
    execute(&mut m, &write, &mut shared);
    let mut w = wcn3990::save::Writer::new();
    m.save(&mut w).unwrap();
    let saved = w.finish();
    let mut r = wcn3990::save::Reader::new(&saved);
    let mut again = Model::load(&mut r).unwrap();
    assert!(r.done());
    assert_eq!(again.committed_writes(), 1);
    let mut sector = [0; 512];
    again.read_image(Path::Fs1, 3 * 512, &mut sector).unwrap();
    assert_eq!(sector, [0x5a; 512]);
    let mut first = [0; 512];
    again.read_image(Path::Fs1, 0, &mut first).unwrap();
    assert_eq!(&first[..], &baselines()[0][..512]);
    // The handle opened before still serves; transaction 2 is still this port's last and is not re-executed.
    let mut fresh = vec![0; BUFFER_BYTES];
    let read = io(3, fs1, false, &[Entry { sector: 3, address: geometry().base(), sectors: 1 }], false);
    let out = execute(&mut again, &read, &mut fresh);
    assert_eq!(Message::parse(&out).unwrap().status(), Ok(()));
    assert_eq!(&fresh[..512], &[0x5a; 512]);
    assert!(again.prepare(peer(), &open(1, Path::Fs1), &fresh).is_err(), "a retired transaction stays retired");
    assert!(Model::load(&mut wcn3990::save::Reader::new(&saved[..saved.len() - 1])).is_err());
}
