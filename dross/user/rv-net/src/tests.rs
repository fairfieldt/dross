extern crate std;
use super::*;
use std::{cell::{Cell, RefCell}, collections::{BTreeMap, VecDeque}, vec, vec::Vec};
struct Mock {
    regs: BTreeMap<u32, u32>,
    phy: [u16; 32],
    bytes: Vec<u8>,
    clock: u64,
    writes: Vec<(u32, u32)>,
    sync: Vec<&'static str>,
    busy: bool,
    physical: u64,
    mdio_samples: RefCell<VecDeque<(u32, u64)>>,
    poll_clock: Cell<Option<u64>>,
    nsr_reads: Cell<usize>,
    delays: usize,
}
impl Mock {
    fn new() -> Self {
        let mut m = Self {
            regs: BTreeMap::new(),
            phy: [0; 32],
            bytes: vec![0; DMA_BYTES],
            clock: 0,
            writes: Vec::new(),
            sync: Vec::new(),
            busy: false,
            physical: 0x90000000,
            mdio_samples: RefCell::new(VecDeque::new()),
            poll_clock: Cell::new(None),
            nsr_reads: Cell::new(0),
            delays: 0,
        };
        m.regs.insert(reg::MID, 0x00070101);
        m.regs.insert(reg::DCFG1, 4 << 25);
        m.regs.insert(reg::SA1B, 0x92d5b370);
        m.regs.insert(reg::SA1B + 4, 0xaef4);
        m.phy[2] = 0x0007;
        m.phy[3] = 0x0771;
        m.phy[0] = 1 << 12;
        m.phy[1] = 4 | 1 << 5 | 1 << 8;
        m.phy[9] = 1 << 9;
        m.phy[10] = 1 << 11;
        m
    }
}
impl Hardware for Mock {
    fn read(&self, r: u32) -> u32 {
        if r == reg::NSR {
            self.nsr_reads.set(self.nsr_reads.get() + 1);
            if let Some((status, clock)) = self.mdio_samples.borrow_mut().pop_front() {
                self.poll_clock.set(Some(clock));
                return status;
            }
            return if self.busy { 0 } else { 4 };
        }
        *self.regs.get(&r).unwrap_or(&0)
    }
    fn write(&mut self, r: u32, v: u32) {
        self.writes.push((r, v));
        if r == reg::TSR || r == reg::RSR || r == reg::ISR {
            let previous = *self.regs.get(&r).unwrap_or(&0);
            self.regs.insert(r, previous & !v);
        } else if r == reg::MAN {
            let p = ((v >> 18) & 31) as usize;
            if (v >> 28) & 3 == 2 {
                self.regs.insert(r, v & !0xffff | self.phy[p] as u32);
            } else {
                self.phy[p] = v as u16;
            }
        } else {
            self.regs.insert(r, v);
        }
    }
    fn management(&mut self, v: u32) {
        self.writes.push((0x100a0000, v));
    }
    fn now(&self) -> u64 {
        self.poll_clock.get().unwrap_or(self.clock)
    }
    fn delay_us(&mut self, us: u32) {
        self.clock += us as u64 * 1000;
        self.delays += 1;
        if let Some(clock) = self.poll_clock.get() {
            self.poll_clock.set(Some(clock.saturating_add(us as u64 * 1000)));
        }
    }
    fn physical(&self) -> u64 {
        self.physical
    }
    fn load(&self, o: usize) -> u32 {
        u32::from_le_bytes(self.bytes[o..o + 4].try_into().unwrap())
    }
    fn store(&mut self, o: usize, v: u32) {
        self.bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn read_bytes(&self, o: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.bytes[o..o + out.len()]);
    }
    fn write_bytes(&mut self, o: usize, b: &[u8]) {
        self.bytes[o..o + b.len()].copy_from_slice(b)
    }
    fn release(&mut self) {
        self.sync.push("release")
    }
    fn acquire(&mut self) {
        self.sync.push("acquire")
    }
}
fn active() -> Gem<Mock> {
    let mut g = Gem::probe(Mock::new(), 125125000, None).unwrap();
    assert!(g.update_link().unwrap());
    g.start().unwrap();
    g
}
#[test]
fn divider_and_clause22_fields() {
    assert_eq!(mdc_divider(125125000), Ok(4 << 18));
    assert_eq!(mdc_divider(0), Err(Error::InvalidClock));
    assert_eq!(mdc_divider(560000001), Err(Error::InvalidClock));
    for (i, max) in [
        20_000_000,
        40_000_000,
        80_000_000,
        120_000_000,
        160_000_000,
        240_000_000,
        320_000_000,
        560_000_000,
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(mdc_divider(*max), Ok((i as u32) << 18));
    }
    assert_eq!(maintenance(3, 7, None), Ok(0x60020000 | 3 << 23 | 7 << 18));
    assert_eq!(maintenance(0, 0, Some(0x1200)), Ok(0x50021200));
    assert_eq!(maintenance(32, 0, None), Err(Error::Address));
}
#[test]
fn negotiation_priority_and_latched_status() {
    assert_eq!(
        resolve(1 << 12, 4, 0x1e0, 0x1e0, 0, 0),
        Ok(Negotiated::DOWN)
    );
    assert_eq!(
        resolve(1 << 12, 4 | 1 << 5, 0x1e0, 0x1e0, 0, 0)
            .unwrap()
            .link
            .mbps,
        100
    );
    assert!(
        resolve(1 << 12, 4 | 1 << 5, 0x1e0, 0x1e0, 0, 0)
            .unwrap()
            .full_duplex
    );
    assert_eq!(
        resolve(1 << 12, 4 | 1 << 5, 0, 0, 1 << 9, 1 << 11)
            .unwrap()
            .link
            .mbps,
        1000
    );
    assert_eq!(resolve(0, 4, 0, 0, 0, 0).unwrap().link.mbps, 10);
    assert_eq!(resolve(1 << 13, 4, 0, 0, 0, 0).unwrap().link.mbps, 100);
}
#[test]
fn invalid_identity_mac_and_mdio_timeout_fail_closed() {
    assert!(!valid_mac([0; 6]));
    assert!(!valid_mac([1, 2, 3, 4, 5, 6]));
    let mut m = Mock::new();
    m.regs.insert(reg::SA1B, 0);
    m.regs.insert(reg::SA1B + 4, 0);
    assert!(matches!(
        Gem::probe(m, 125000000, None),
        Err(Error::Identity)
    ));
    let mut m = Mock::new();
    m.busy = true;
    assert!(matches!(
        Gem::probe(m, 125000000, None),
        Err(Error::Timeout)
    ));
}
#[test]
fn rings_use_32bit_addresses_wrap_and_no_offloads() {
    let g = active();
    let m = g.hardware();
    assert_eq!(m.read(reg::HASH_LOW), u32::MAX);
    assert_eq!(m.read(reg::HASH_HIGH), u32::MAX);
    assert_ne!(m.read(reg::NCFGR) & (1 << 6), 0);
    assert_eq!(g.identity.mac, [0x70, 0xb3, 0xd5, 0x92, 0xf4, 0xae]);
    assert_eq!(m.load((RX_COUNT - 1) * 8) & 3, 2);
    assert_eq!(
        m.load(TX_DESC + (TX_COUNT - 1) * 8 + 4),
        reg::USED | reg::WRAP
    );
    assert_eq!(
        m.read(reg::DMACFG) & ((1 << 30) | (1 << 11) | (1 << 6) | (1 << 7) | (3 << 28)),
        0
    );
    assert_eq!(m.read(reg::NCFGR) & (3 << 21), 2 << 21);
    assert_eq!(m.read(reg::NCFGR) & (1 << 10), 1 << 10);
    assert_eq!(m.read(reg::RBQP), 0x90000000);
    assert_eq!(m.read(reg::TBQP), 0x90000000 + TX_DESC as u32);
}
#[test]
fn tx_bounded_ring_completion_timeout_and_error() {
    let mut g = active();
    for n in 0..TX_COUNT {
        g.send(&[n as u8; 60]).unwrap();
    }
    assert_eq!(g.send(&[0; 60]), Err(Error::QueueFull));
    assert_eq!(&g.hardware().bytes[TX_DATA..TX_DATA + 60], &[0; 60]);
    g.hardware_mut().store(TX_DESC + 4, reg::USED);
    assert_eq!(g.reap(), Ok(1));
    g.send(&[9; 60]).unwrap();
    assert_eq!(g.tx_count, TX_COUNT);
    g.hardware_mut().clock += TX_TIMEOUT + 1;
    assert_eq!(g.reap(), Err(Error::Timeout));
    g.hardware_mut().store(TX_DESC + 8 + 4, reg::USED | 1 << 29);
    assert_eq!(g.reap(), Err(Error::TxFault));
}
#[test]
fn tx_restarts_a_transmitter_that_stopped_with_frames_queued() {
    let mut g = active();
    g.send(&[1; 60]).unwrap();
    g.send(&[2; 60]).unwrap();
    let start = reg::MPE | reg::TE | reg::RE | reg::TSTART;
    let starts = |g: &Gem<Mock>| g.hardware().writes.iter().filter(|w| **w == (reg::NCR, start)).count();
    // Still running: it'll get to them.
    g.hardware_mut().regs.insert(reg::TSR, reg::TGO);
    let before = starts(&g);
    assert_eq!(g.reap(), Ok(0));
    assert_eq!(starts(&g), before);
    // It stopped at a used descriptor just as the last frame was queued, so that one's TSTART was lost.
    g.hardware_mut().regs.insert(reg::TSR, 0);
    g.hardware_mut().store(TX_DESC + 4, reg::USED);
    assert_eq!(g.reap(), Ok(1));
    assert_eq!(starts(&g), before + 1);
    // Nothing queued, nothing to start.
    g.hardware_mut().store(TX_DESC + 8 + 4, reg::USED);
    let before = starts(&g);
    assert_eq!(g.reap(), Ok(1));
    assert_eq!(starts(&g), before);
}
#[test]
fn rx_validates_full_frame_releases_and_wraps() {
    let mut g = active();
    let mut out = [0; 1514];
    assert_eq!(g.receive(&mut out), Ok(None));
    for i in 0..RX_COUNT {
        let addr = g.hardware().load(i * 8);
        g.hardware_mut().store(i * 8, addr | 1);
        g.hardware_mut().store(i * 8 + 4, (3 << 14) | 60);
        g.hardware_mut()
            .write_bytes(RX_DATA + i * BUFFER, &[i as u8; 60]);
        assert_eq!(g.receive(&mut out), Ok(Some(60)));
        assert_eq!(&out[..60], &[i as u8; 60]);
        assert_eq!(g.hardware().load(i * 8), addr);
    }
    assert_eq!(g.rx, 0);
    let addr = g.hardware().load(0);
    g.hardware_mut().store(0, addr | 1);
    g.hardware_mut().store(4, 1 << 14 | 2000);
    assert_eq!(g.receive(&mut out), Ok(None));
    assert_eq!(g.dropped, 1);
    assert_eq!(g.hardware().load(0) & 1, 0);
}
#[test]
fn stop_requires_tgo_clear_and_disables_queues() {
    let mut g = active();
    g.hardware_mut().regs.insert(reg::TSR, reg::TGO);
    assert_eq!(g.stop(), Err(Error::Timeout));
    assert!(g.running());
    assert_ne!(g.hardware().read(reg::TBQP), 0);
    g.hardware_mut().regs.insert(reg::TSR, 0);
    g.stop().unwrap();
    assert!(!g.running());
    assert_eq!(g.hardware().read(reg::NCR) & (reg::RE | reg::TE), 0);
    assert_eq!(g.hardware().read(reg::TBQP), 0);
    assert_eq!(g.hardware().read(reg::RBQP), 0);
    assert_eq!(g.send(&[0; 60]), Err(Error::NotRunning));
}
#[test]
fn out_of_range_dma_refused_before_enable() {
    let mut g = Gem::probe(Mock::new(), 125000000, None).unwrap();
    g.update_link().unwrap();
    g.hardware_mut().physical = 0xfffff000;
    assert_eq!(g.start(), Err(Error::Address));
    assert_eq!(g.hardware().read(reg::NCR) & (reg::RE | reg::TE), 0);
}

#[test]
fn status_clear_mode_and_mdio_write() {
    let mut g = active();
    assert!(g.hardware().writes.contains(&(reg::ISR, u32::MAX)));
    g.hardware_mut().regs.insert(reg::ISR, 1 << 11);
    assert_eq!(g.reap(), Err(Error::DmaFault));
    assert_eq!(g.hardware().read(reg::ISR), 0);
    g.mdio_write(4, 0x01e1).unwrap();
    assert_eq!(g.mdio_read(4), Ok(0x01e1));
    let mut m = Mock::new();
    m.regs.insert(reg::DCFG1, 4 << 25 | 1 << 23);
    let mut g = Gem::probe(m, 125125000, None).unwrap();
    g.update_link().unwrap();
    g.start().unwrap();
    assert!(!g.hardware().writes.iter().any(|(r, _)| *r == reg::ISR));
}
#[test]
fn mii_speed_uses_phy_clock_and_full_duplex() {
    let mut m = Mock::new();
    m.phy[9] = 0;
    m.phy[10] = 0;
    m.phy[4] = 1 << 8;
    m.phy[5] = 1 << 8;
    let mut g = Gem::probe(m, 125125000, None).unwrap();
    g.update_link().unwrap();
    assert_eq!(g.negotiated.link.mbps, 100);
    assert!(g.negotiated.full_duplex);
    assert_eq!(g.hardware().read(reg::NCFGR) & ((1 << 10) | 3), 3);
    assert!(g.hardware().writes.contains(&(0x100a0000, 1)));
}

// Each NSR read can let hardware complete or the polling thread lose CPU time.
// The script controls that ordering without changing the production clock API.
fn mdio_script(start: u64, samples: &[(u32, u64)]) -> Gem<Mock> {
    let mut g = Gem::probe(Mock::new(), 125125000, None).unwrap();
    let m = g.hardware_mut();
    m.poll_clock.set(Some(start));
    m.mdio_samples = RefCell::new(samples.iter().copied().collect());
    m.nsr_reads.set(0);
    m.delays = 0;
    m.writes.clear();
    g
}
#[test]
fn mdio_final_read_accepts_ready_at_and_after_deadline() {
    for checked in [MDIO_TIMEOUT, MDIO_TIMEOUT + 100_000_000] {
        let mut g = mdio_script(0, &[(0, checked), (4, checked)]);
        assert_eq!(g.wait_mdio(), Ok(()));
        assert_eq!(g.hardware().nsr_reads.get(), 2);
        assert_eq!(g.hardware().delays, 0);
    }
}
#[test]
fn mdio_final_read_still_busy_times_out_without_retry_or_delay() {
    let mut g = mdio_script(0, &[(0, MDIO_TIMEOUT), (0, MDIO_TIMEOUT), (4, MDIO_TIMEOUT + 1)]);
    assert_eq!(g.wait_mdio(), Err(Error::Timeout));
    assert_eq!(g.hardware().nsr_reads.get(), 2);
    assert_eq!(g.hardware().delays, 0);
    assert_eq!(g.hardware().mdio_samples.borrow().len(), 1);
    assert!(g.hardware().writes.is_empty());
}
#[test]
fn mdio_before_deadline_keeps_normal_poll_delay() {
    let mut g = mdio_script(0, &[(0, MDIO_TIMEOUT - 1), (4, MDIO_TIMEOUT + 9_999)]);
    assert_eq!(g.wait_mdio(), Ok(()));
    assert_eq!(g.hardware().nsr_reads.get(), 2);
    assert_eq!(g.hardware().delays, 1);
}
#[test]
fn mdio_ready_sample_does_not_need_a_final_read() {
    let mut g = mdio_script(0, &[(4, MDIO_TIMEOUT + 1)]);
    assert_eq!(g.wait_mdio(), Ok(()));
    assert_eq!(g.hardware().nsr_reads.get(), 1);
    assert_eq!(g.hardware().delays, 0);
}
#[test]
fn mdio_final_read_handles_saturated_deadline() {
    let mut g = mdio_script(u64::MAX - 1, &[(0, u64::MAX), (4, u64::MAX)]);
    assert_eq!(g.wait_mdio(), Ok(()));
    assert_eq!(g.hardware().nsr_reads.get(), 2);
    assert_eq!(g.hardware().delays, 0);
}
#[test]
fn mdio_read_and_write_use_final_condition_in_both_waits_without_reissuing() {
    for before in [true, false] {
        for writing in [true, false] {
            let samples = if before {
                vec![(0, MDIO_TIMEOUT), (4, MDIO_TIMEOUT), (4, MDIO_TIMEOUT)]
            } else {
                vec![(4, 0), (0, MDIO_TIMEOUT), (4, MDIO_TIMEOUT)]
            };
            let mut g = mdio_script(0, &samples);
            if writing { assert_eq!(g.mdio_write(4, 0x01e1), Ok(())); }
            else { assert_eq!(g.mdio_read(2), Ok(7)); }
            let commands: Vec<_> = g.hardware().writes.iter().filter(|(r, _)| *r == reg::MAN).collect();
            assert_eq!(commands.len(), 1);
            assert_eq!(g.hardware().nsr_reads.get(), 3);
            assert_eq!(g.hardware().delays, 0);
        }
    }
}
