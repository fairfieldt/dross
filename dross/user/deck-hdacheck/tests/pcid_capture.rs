//! Exact cached HDA configuration through the unchanged real pcid power parser.
use pcid::power::{self, Host};
#[derive(Clone)]
struct Pci {
    cfg: [u8; 4096],
    writes: Vec<(u16, u8, u32)>,
}
impl Pci {
    fn new() -> Self {
        let mut p = Self {
            cfg: *include_bytes!("data/stock0401-full-config.bin"),
            writes: vec![],
        };
        // Model ONLY the native126 accepted command/PM/MSI state. Stock was D3.
        for (at, v) in [(4, 0x402u16), (0x54, 0), (0xa2, 0x80)] {
            p.cfg[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        p
    }
}
impl Host for Pci {
    fn root_bus(&self) -> u8 {
        4
    } // isolated function-capture fixture; not a new topology policy
    fn read(&mut self, b: u16, at: u16, n: u8) -> u32 {
        assert_eq!(b, 0x401);
        (0..n as usize)
            .map(|i| (self.cfg[at as usize + i] as u32) << (8 * i))
            .sum()
    }
    fn write(&mut self, b: u16, at: u16, n: u8, v: u32) {
        assert_eq!(b, 0x401);
        self.writes.push((at, n, v));
        for i in 0..n as usize {
            self.cfg[at as usize + i] = (v >> (8 * i)) as u8;
        }
    }
    fn table_read(&mut self, _: u16, _: u16, _: u8) -> Option<u32> {
        panic!("HDA has no MSI-X")
    }
    fn table_write(&mut self, _: u16, _: u16, _: u8, _: u32) -> bool {
        panic!("HDA has no MSI-X")
    }
    fn delay_ms(&mut self, _: u32) {}
}
fn function() -> power::Function {
    power::Function {
        bdf: 0x401,
        kernel_owned: false,
        retention: power::Retention {
            owner: Some(1),
            domain: None,
            irqs: vec![],
        },
    }
}
fn request(opcode: u8) -> power::Request {
    power::Request {
        opcode,
        iommu_ready: opcode == 2,
        epoch: 123,
    }
}
#[test]
fn newly_owned_hda_known_caps_freeze_restore_thaw_without_vendor_writes_or_dma() {
    let mut pci = Pci::new();
    let mut session = power::Session::default();
    for op in [1, 2, 3] {
        session
            .command(&mut pci, &[function()], request(op))
            .unwrap();
    }
    assert_eq!(session.state(), power::State::Running);
    assert_eq!(pci.read(0x401, 4, 2), 0x402);
    assert_eq!(pci.read(0x401, 0xa2, 2), 0x80);
    assert!(
        !pci.writes
            .iter()
            .any(|(at, _, _)| (0x100..0x110).contains(at)),
        "VSEC metadata must be verified, never replayed"
    );
    assert!(
        !pci.writes
            .iter()
            .any(|(at, n, v)| *at == 4 && *n == 2 && v & 4 != 0)
    );
}
#[test]
fn unknown_cap_or_changed_identity_still_refuses_without_relaxation() {
    for (at, value) in [(0x48, 0xfe), (0x100, 0xfe)] {
        let mut pci = Pci::new();
        pci.cfg[at] = value;
        let mut s = power::Session::default();
        assert!(s.command(&mut pci, &[function()], request(1)).is_err());
        assert!(pci.writes.is_empty());
    }
    let mut pci = Pci::new();
    let mut s = power::Session::default();
    s.command(&mut pci, &[function()], request(1)).unwrap();
    pci.cfg[0] = 0xff;
    assert!(s.command(&mut pci, &[function()], request(2)).is_err());
    assert_eq!(s.state(), power::State::Quarantined);
}

#[test]
fn owner_eof_after_freeze_or_restore_quarantines_without_releasing_snapshot() {
    for restored in [false, true] {
        let mut pci = Pci::new();
        let mut session = power::Session::default();
        let functions = [function()];
        let original = functions[0].retention.clone();
        session.command(&mut pci, &functions, request(1)).unwrap();
        if restored {
            session.command(&mut pci, &functions, request(2)).unwrap();
        }
        let count = session.count();
        assert_eq!(count, 1);
        pci.writes.clear();
        // pcid::release sees this owner's non-Running session and calls this
        // exact method, returning before release_function/domain/IRQ cleanup.
        session.disconnected();
        assert_eq!(session.state(), power::State::Quarantined);
        assert_eq!(session.count(), count);
        assert_eq!(session.epoch(), 123);
        assert_eq!(functions[0].retention, original);
        for op in [2, 3] {
            assert_eq!(
                session
                    .command(&mut pci, &functions, request(op))
                    .unwrap_err()
                    .error,
                power::Error::State
            );
        }
        assert!(pci.writes.is_empty());
        assert_eq!(pci.read(0x401, 4, 2) & 4, 0);
    }
}
