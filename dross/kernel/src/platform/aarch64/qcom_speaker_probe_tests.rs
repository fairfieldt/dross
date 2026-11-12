use super::*;
use alloc::vec::Vec;
#[test]
fn handed_metadata_fences_before_any_mapping_or_irq() {
    let t = fdt::Fdt::new(crate::FIXTURE).unwrap();
    assert!(admit(&t).is_ok());
    for data in crate::BAD_FIXTURES {
        assert!(admit(&fdt::Fdt::new(data).unwrap()).is_err());
    }
    crate::mem::FORBID.store(true, core::sync::atomic::Ordering::SeqCst);
    assert!(admit(&t).is_err());
    crate::mem::FORBID.store(false, core::sync::atomic::Ordering::SeqCst);
    assert!(!kernel_mmio_owned(SE, 4096));
}
#[test]
fn pads_require_exact_v2_inherited_functions_inactive_irq_and_reset_high() {
    let good = [[8, 0, 2], [12, 0, 2], [0x200, 2, 2]];
    pads_ready(&good).unwrap();
    for i in 0..3 {
        for flag in [1, 0x100] {
            let mut p = good;
            p[i][2] |= flag;
            assert!(pads_ready(&p).is_err());
        }
    }
    for i in 0..2 {
        for cfg in [0, 1, 4, 8, 12, 0x208, 0x20c, 0x48, 0x4c] {
            let mut p = good;
            p[i][0] = cfg;
            if cfg != good[i][0] {
                assert!(pads_ready(&p).is_err());
            }
        }
    }
    for (ctl, out) in [(0, 2), (0x204, 2), (0x200, 0)] {
        let mut p = good;
        p[2] = [ctl, out, 2];
        assert!(pads_ready(&p).is_err());
    }
}
struct Bus {
    reads: Vec<u16>,
    values: [u8; 5],
    fail: usize,
}
impl Bus {
    fn new() -> Self {
        Self {
            reads: Vec::new(),
            values: [0, 0, 0x43, 0, 0],
            fail: usize::MAX,
        }
    }
}
impl I2c for Bus {
    fn write(&mut self, _: u8, _: &[u8]) -> qcom_geni::Result<()> {
        panic!("amp value write forbidden")
    }
    fn write_read(&mut self, a: u8, b: &[u8], r: &mut [u8]) -> qcom_geni::Result<()> {
        assert_eq!(a, 0x3a);
        assert_eq!(b.len(), 2);
        assert_eq!(r.len(), 1);
        let reg = u16::from_be_bytes(b.try_into().unwrap());
        assert_eq!(reg, [0xff, 0x3a, 0x1ff, 0xff, 0x3a][self.reads.len()]);
        let n = self.reads.len();
        self.reads.push(reg);
        if n == self.fail {
            return Err(qcom_geni::Error::Nack);
        }
        r[0] = self.values[n];
        Ok(())
    }
}
#[test]
fn only_five_fixed_big_endian_reads_and_all_failures_stop_no_retry() {
    let mut b = Bus::new();
    let mut t = IdentityTrace::default();
    let i = read_identity(&mut b, &mut t).unwrap();
    assert_eq!(i.revision, 0x43);
    assert_eq!(b.reads, [0xff, 0x3a, 0x1ff, 0xff, 0x3a]);
    assert_eq!(t.completed, 5);
    for n in 0..5 {
        let mut b = Bus::new();
        b.fail = n;
        let mut t = IdentityTrace::default();
        assert!(read_identity(&mut b, &mut t).is_err());
        assert_eq!(b.reads.len(), n + 1);
        assert_eq!(t.completed, n as u8);
    }
    for n in [0, 1, 3, 4] {
        let mut b = Bus::new();
        b.values[n] = 1;
        let mut t = IdentityTrace::default();
        assert!(read_identity(&mut b, &mut t).is_err());
        assert_eq!(b.reads.len(), if n < 2 { 2 } else { 5 });
    }
    for revision in [0, 1, 0x40, 0xff] {
        let mut b = Bus::new();
        b.values[2] = revision;
        assert_eq!(
            read_identity(&mut b, &mut IdentityTrace::default())
                .unwrap()
                .revision,
            revision
        );
    }
}
#[test]
fn pio_gate_has_no_amp_payload_dma_other_slave_or_length_operand() {
    for slave in 0..128 {
        assert_eq!(
            pio_write(0x600, 0x08000004 | (slave << 9), 2, 1, None, None),
            slave == 0x3a
        );
        assert_eq!(
            pio_write(0x600, 0x10000000 | (slave << 9), 2, 1, None, None),
            slave == 0x3a
        );
    }
    for n in 0..1024 {
        assert_eq!(pio_write(0x26c, n, 2, 1, None, None), n == 2);
        assert_eq!(pio_write(0x270, n, 2, 1, None, None), n == 1);
    }
    for word in 0..65536 {
        assert_eq!(
            pio_write(0x700, word, 2, 1, None, None),
            [0xff00, 0x3a00, 0xff01].contains(&word)
        );
    }
    for o in [
        0xc30, 0xc40, 0xc44, 0xd30, 0xd40, 0xd44, 0xe18, 0x258, 0x900, 0x8, 0xffc,
    ] {
        assert!(!pio_write(o, 0, 2, 1, None, None));
    }
    assert!(!pio_write(0x28, 0x7f, 2, 1, None, None));
    assert!(pio_write(0x28, 0x107f, 2, 1, Some(0x1000), None));
    assert!(!pio_write(0xe30, 0xf, 2, 1, None, None));
    assert!(pio_write(0xe30, 0x1f, 2, 1, None, Some(0x10)));
    assert!(!pio_write(0x700, 0xff00, 1, 1, None, None));
}
#[test]
fn actual_power_fixed4ack_no_analog_no_source_rewrite_and_terminal_failure() {
    use crate::{
        boundary as b,
        speaker_power::{SpeakerPower, State},
    };
    let bytes = crate::database();
    let db = Database::parse(&bytes).unwrap();
    let run = |fail| {
        let mut bus = b::Bus::new();
        bus.registers.insert((0, 0x174f8), 1);
        let mut r = Rsc::claim(&bus, b::layout()).unwrap();
        let mut p = SpeakerPower::prepare(&db).unwrap();
        let mut l = common::ledger::Ledger::new();
        p.register_boot_policy(&db, &mut l).unwrap();
        assert_eq!(l.entries().len(), 8);
        r.install_ledger(l).unwrap();
        bus.fail = fail;
        let result = p.hold(&mut bus, &mut r);
        (bus, r, p, result)
    };
    let (good, r, p, result) = run(usize::MAX);
    assert!(result.is_ok());
    assert_eq!(p.state(), State::Held);
    assert_eq!(r.completed(), 4);
    assert!(
        good.writes
            .iter()
            .filter(|(b, _, _)| *b == common::Block::Gcc)
            .all(|(_, o, _)| [0x52000, 0x5200c].contains(o))
    );
    assert_eq!(
        good.registers[&(0, 0x5200c)] & Engine::Speaker4.votes(),
        Engine::Speaker4.votes()
    );
    assert!(
        r.ledger()
            .unwrap()
            .entries()
            .iter()
            .all(|e| (e.address >> 16 & 7) != 4)
    );
    for fail in 0..good.writes.len() {
        let (mut b, mut r, mut p, x) = run(fail);
        assert!(x.is_err());
        assert_eq!(p.state(), State::Uncertain);
        let n = b.writes.len();
        assert!(p.hold(&mut b, &mut r).is_err());
        assert_eq!(b.writes.len(), n);
    }
}
struct Guard(bool);
unsafe impl OperationGuard for Guard {
    fn deadline(&self) -> u64 {
        5_000_000_000
    }
    fn verify_deadline(&self, now: u64, d: u64) -> Result<(), Error> {
        if self.0 && d == self.deadline() && now < d {
            Ok(())
        } else {
            Err(Error::TimedOut)
        }
    }
    fn complete_after_healthy_publication(&mut self) -> Result<(), Error> {
        panic!("probe never completes or renews caller's guard")
    }
}
#[test]
fn source_uses_live_static_rcg_when_dfs_off_and_selected_bank_when_dfs_on() {
    let mut words = [0u32; 1024];
    let se = words.as_mut_ptr() as u64;
    let mut b = crate::boundary::Bus::new();
    b.registers.insert((0, 0x5200c), Engine::Speaker4.votes());
    b.registers.insert((0, 0x174f8), 0x101);
    b.registers.insert((0, 0x17510), 1);
    let static_pll = source(se, &b, &Guard(true)).unwrap();
    assert!(!static_pll.banks[0].cxo_19m2());
    b.registers.insert((0, 0x17508), 1);
    let dfs = source(se, &b, &Guard(true)).unwrap();
    assert!(dfs.banks[0].cxo_19m2());
    assert!(b.writes.is_empty());
    unsafe {
        core::ptr::write_volatile(words.as_mut_ptr().add(0x7c / 4), 8);
    }
    assert!(source(se, &b, &Guard(true)).is_err());
    assert!(source(0, &b, &Guard(false)).is_err()); // guard before any volatile read
}
#[test]
fn zz_actual_outer_acquire_preflight_and_irq_failure_hold_without_clock_or_map() {
    let mut b = crate::boundary::Bus::new();
    let mut r = Rsc::claim(&b, crate::boundary::layout()).unwrap();
    let bytes = crate::database();
    let db = Database::parse(&bytes).unwrap();
    assert!(matches!(
        acquire(&mut b, &mut r, &db, &Guard(true)),
        Err(Error::NotSupported)
    ));
    assert!(PENDING.lock().is_none());
    register(&fdt::Fdt::new(crate::FIXTURE).unwrap()).unwrap();
    assert!(register(&fdt::Fdt::new(crate::FIXTURE).unwrap()).is_err());
    for p in [SE, PADS[0], PADS[1], PADS[2], 0x117000, 0x152000] {
        assert!(kernel_mmio_owned(p, 4096));
    }
    assert!(!kernel_mmio_owned(0xa90000, 4096));
    assert!(matches!(
        acquire(&mut b, &mut r, &db, &Guard(false)),
        Err(Error::TimedOut)
    ));
    assert!(PENDING.lock().is_none());
    assert!(matches!(
        acquire(&mut b, &mut r, &db, &Guard(true)),
        Err(Error::NotSupported)
    ));
    assert!(PENDING.lock().as_ref().unwrap().lock().failed);
    assert!(b.writes.is_empty());
    assert!(matches!(
        acquire(&mut b, &mut r, &db, &Guard(true)),
        Err(Error::Busy)
    ));
    assert!(b.writes.is_empty());
}
