use deck_hdacheck::memory_observe::{Command, Facts, Observer, Refusal, Stage};
use deck_hdacheck::retained::{Hardware, Machine, ResetLease, wire::*};
use deck_hdacheck::{BAR_BYTES, Error, Inventory, Reader, Register};
struct Io {
    cfg: [u8; 256],
    bar: [u8; BAR_BYTES],
    mmio: Vec<usize>,
    writes: Vec<u16>,
    mapped: usize,
    allowed: bool,
    failed: bool,
    now: u64,
}
fn put(b: &mut [u8], at: usize, n: usize, v: u32) {
    for i in 0..n {
        b[at + i] = (v >> (i * 8)) as u8;
    }
}
fn id() -> Inventory {
    Inventory {
        bdf: 0x401,
        vendor: 0x1002,
        device: 0x1640,
        class: 0x040300,
        bar_base: 0x803c0000,
        bar_size: 0x4000,
        bar_flags: 0,
    }
}
impl Io {
    fn new() -> Self {
        let mut cfg = *include_bytes!("data/stock0401-config.bin");
        put(&mut cfg, 4, 2, 0);
        put(&mut cfg, 0x54, 2, 0);
        put(&mut cfg, 0xa2, 2, 0x80);
        Self {
            cfg,
            bar: [0; BAR_BYTES],
            mmio: vec![],
            writes: vec![],
            mapped: 0,
            allowed: true,
            failed: false,
            now: 1_000_000,
        }
    }
}
impl Reader for Io {
    fn config(&mut self, at: u16, n: u8) -> deck_hdacheck::Result<u32> {
        if !self.allowed || self.failed {
            return Err(Error::Transport);
        }
        self.now += 10;
        Ok((0..n as usize)
            .map(|i| (self.cfg[at as usize + i] as u32) << (8 * i))
            .sum())
    }
    fn map_read_only(&mut self, _: u64, _: usize) -> deck_hdacheck::Result<()> {
        assert!(self.allowed && !self.failed);
        self.mapped += 1;
        Ok(())
    }
    fn mmio(&mut self, at: usize, n: u8) -> deck_hdacheck::Result<u32> {
        assert!(self.allowed && !self.failed);
        assert_eq!(self.mapped, 1);
        self.mmio.push(at);
        self.now += 10;
        Ok((0..n as usize)
            .map(|i| (self.bar[at + i] as u32) << (8 * i))
            .sum())
    }
    fn now_us(&mut self) -> u64 {
        self.now
    }
    fn observed(&mut self, _: Register, _: u32) {}
}
impl Observer for Io {
    fn command(&mut self, c: Command) -> deck_hdacheck::Result<()> {
        assert!(self.allowed && !self.failed);
        assert!(self.writes.len() < 2);
        self.writes.push(c.value());
        put(&mut self.cfg, 4, 2, c.value() as u32);
        Ok(())
    }
    fn stop(&mut self) {
        self.failed = true;
        self.allowed = false;
    }
    fn stage(&mut self, _: Stage, _: Option<Facts>) {}
}
struct Device {
    io: Io,
    proof: ResetLease,
    checks: usize,
}
impl Hardware for Device {
    fn revalidate(&mut self) -> Result<(), Refusal> {
        self.checks += 1;
        if self.io.failed {
            return Err(Error::Transport.into());
        }
        self.io.allowed = true;
        let result = self.proof.revalidate(&mut self.io);
        self.io.allowed = false;
        result
    }
    fn now_ns(&mut self) -> u64 {
        self.io.now * 1000
    }
    fn quarantine(&mut self) {
        self.io.stop();
    }
}
fn setup() -> (Machine, Device) {
    let mut io = Io::new();
    let proof = ResetLease::initialize(&mut io, id()).unwrap();
    let m = Machine::initialized(&proof, io.now * 1000);
    io.allowed = false;
    (
        m,
        Device {
            io,
            proof,
            checks: 0,
        },
    )
}
fn req(operation: Operation, sequence: u64) -> Request {
    Request {
        operation,
        epoch: 123,
        sequence,
        flags: if operation == Operation::Restore {
            RESTORE_PROOF
        } else {
            0
        },
    }
}
#[test]
fn reset_owner_reads_only_acknowledged_reset_and_wake_persistent_fields() {
    let (_, d) = setup();
    assert_eq!(d.io.writes, [0x400, 0x402]);
    assert_eq!(d.io.mmio, [8, 0xc, 0xe, 8]);
    assert_eq!(d.io.mapped, 1);
}
#[test]
fn crst1_or_other_gctl_bits_refuse_without_active_engine_reads() {
    for gctl in [1, 2, 0x100] {
        let mut io = Io::new();
        put(&mut io.bar, 8, 4, gctl);
        assert!(ResetLease::initialize(&mut io, id()).is_err());
        assert_eq!(io.mmio, [8]);
        assert!(io.failed);
    }
}
#[test]
fn wakeen_or_statests_nonzero_refuses_without_clearing() {
    for at in [0xc, 0xe] {
        let mut io = Io::new();
        io.bar[at] = 1;
        assert!(ResetLease::initialize(&mut io, id()).is_err());
        assert_eq!(io.bar[at], 1);
        assert_eq!(io.writes, [0x400, 0x402]);
        assert!(io.failed);
    }
}
#[test]
fn seal_and_restore_revalidate_without_further_stores_or_remapping() {
    let (mut m, mut d) = setup();
    let initial = d.io.mmio.len();
    let a = m.handle(&mut d, req(Operation::Seal, 1));
    assert_eq!(
        (a.status, a.state, a.phase, a.generation),
        (Status::Ok, State::Sealed, Phase::BeforeGpu, 2)
    );
    assert_eq!(d.io.mmio.len(), initial + 4);
    assert!(!d.io.allowed);
    let b = m.handle(&mut d, req(Operation::Restore, 2));
    assert_eq!(
        (b.status, b.state, b.phase, b.generation),
        (Status::Ok, State::ResetOwned, Phase::NoWriteRestored, 3)
    );
    assert_eq!(d.io.mmio.len(), initial + 8);
    assert_eq!(d.io.writes, [0x400, 0x402]);
    assert_eq!(d.io.mapped, 1);
    assert!(!d.io.allowed);
}
#[test]
fn sealed_queries_and_exact_duplicates_never_touch_hardware() {
    let (mut m, mut d) = setup();
    let r = req(Operation::Seal, 1);
    let first = m.handle(&mut d, r);
    let count = d.io.mmio.len();
    assert_eq!(m.handle(&mut d, r), first);
    let q = req(Operation::Query, 2);
    let reply = m.handle(&mut d, q);
    assert_eq!(reply.generation, first.generation);
    assert_eq!(reply.checked_ns, first.checked_ns);
    assert_eq!(m.handle(&mut d, q), reply);
    assert_eq!(d.io.mmio.len(), count);
    assert_eq!(d.checks, 1);
}
#[test]
fn changed_latest_or_stale_request_quarantines_and_cannot_replay_old_success() {
    for bad in [
        Request {
            flags: 1,
            ..req(Operation::Seal, 1)
        },
        req(Operation::Query, 1),
    ] {
        let (mut m, mut d) = setup();
        let good = req(Operation::Seal, 1);
        assert_eq!(m.handle(&mut d, good).status, Status::Ok);
        let reply = m.handle(&mut d, bad);
        assert_ne!(reply.status, Status::Ok);
        assert_eq!(reply.state, State::Quarantined);
        assert!(d.io.failed);
        assert_ne!(m.handle(&mut d, good).status, Status::Ok);
        assert_eq!(d.checks, 1);
    }
}
#[test]
fn wrong_epoch_state_flags_and_zero_sequence_never_restore_hardware() {
    for bad in [
        Request {
            epoch: 124,
            ..req(Operation::Restore, 2)
        },
        Request {
            flags: 0,
            ..req(Operation::Restore, 2)
        },
        Request {
            flags: 15,
            ..req(Operation::Restore, 2)
        },
        req(Operation::Seal, 2),
        Request {
            sequence: 0,
            ..req(Operation::Query, 2)
        },
    ] {
        let (mut m, mut d) = setup();
        m.handle(&mut d, req(Operation::Seal, 1));
        let before = d.io.mmio.len();
        let reply = m.handle(&mut d, bad);
        assert_ne!(reply.status, Status::Ok);
        assert_eq!(reply.state, State::Quarantined);
        assert_eq!(d.io.mmio.len(), before);
        assert_eq!(d.checks, 1);
    }
}
#[test]
fn controller_or_pci_drift_on_restore_quarantines_without_cleanup() {
    for (space, at, value) in [
        (true, 8, 1),
        (true, 0xc, 1),
        (true, 0xe, 1),
        (false, 4, 0x406),
        (false, 0x54, 3),
        (false, 0xa2, 0x81),
    ] {
        let (mut m, mut d) = setup();
        m.handle(&mut d, req(Operation::Seal, 1));
        if space {
            put(&mut d.io.bar, at, 2, value);
        } else {
            put(&mut d.io.cfg, at, 2, value);
        }
        let reply = m.handle(&mut d, req(Operation::Restore, 2));
        assert_eq!(reply.status, Status::Hardware);
        assert_eq!(reply.state, State::Quarantined);
        assert!(d.io.failed);
        assert_eq!(d.io.writes, [0x400, 0x402]);
    }
}
#[test]
fn eof_or_reply_loss_quarantines_and_blocks_old_ack_replay() {
    let (mut m, mut d) = setup();
    let r = req(Operation::Seal, 1);
    m.handle(&mut d, r);
    let before = d.io.mmio.len();
    m.disconnect(&mut d);
    assert!(d.io.failed);
    assert_eq!(m.handle(&mut d, r).status, Status::Quarantined);
    assert_eq!(d.io.mmio.len(), before);
}
#[test]
fn private_wire_rejects_unknown_op_sizes_and_reserved_fields() {
    let raw = req(Operation::Seal, 1).encode();
    assert_eq!(Request::decode(&raw), Some(req(Operation::Seal, 1)));
    for n in [0, 16, 31] {
        assert!(Request::decode(&raw[..n]).is_none());
    }
    for at in [0, 4, 28, 31] {
        let mut b = raw;
        b[at] = 0xff;
        assert!(Request::decode(&b).is_none());
    }
    let (mut m, mut d) = setup();
    let reply = m.handle(&mut d, req(Operation::Seal, 1));
    let b = reply.encode();
    assert_eq!(Reply::decode(&b), Some(reply));
    for at in [0, 4, 32, 36, 56, 63] {
        let mut bad = b;
        bad[at] = 0xff;
        assert!(Reply::decode(&bad).is_none());
    }
}
