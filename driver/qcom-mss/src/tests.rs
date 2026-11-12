extern crate std;
use crate::{assign::*, firmware::*, startup::*, *};
use qcom_mdt::{Plan, Region, Segment};
use std::{cell::RefCell, rc::Rc, vec, vec::Vec};
fn firmware() -> Firmware {
    Firmware {
        mba: vec![0xa5; 128],
        modem: Plan {
            metadata: vec![0x7f; 64],
            segments: vec![
                Segment { index: 2, destination: MPSS_BASE, memory_size: 4096, data: vec![42; 128] },
                Segment { index: 3, destination: MPSS_BASE + 8192, memory_size: 8192, data: vec![43; 128] },
            ],
            region: Region { base: MPSS_BASE, size: MPSS_BYTES },
            relocation_base: 0,
            footprint: 16384,
            relocatable: true,
        },
        boot_address: MPSS_BASE as u32,
        code_length: 12288,
    }
}
#[derive(Default)]
struct Fake {
    writes: Vec<(Block, u32, u32)>,
    powers: Vec<Power>,
    transfers: Vec<(Kind, Owners, Owners)>,
    staged: Vec<u16>,
    status: u32,
    length: u32,
    fail_assign: bool,
    drops: u32,
}
struct Adapter(Rc<RefCell<Fake>>);
impl Drop for Adapter {
    fn drop(&mut self) {
        self.0.borrow_mut().drops += 1;
    }
}
impl Backend for Adapter {
    fn power(&mut self, p: Power, _: u64) -> Result<()> {
        self.0.borrow_mut().powers.push(p);
        Ok(())
    }
    fn read(&mut self, b: Block, o: u32) -> Result<u32> {
        let m = self.0.borrow();
        Ok(match (b, o) {
            (Block::Qdsp, SLEEP) => 1,
            (Block::Rmb, MSS_STATUS) | (Block::Rmb, PBL_STATUS) => 1,
            (Block::Rmb, MBA_STATUS) => m.status,
            (Block::Rmb, CODE_LENGTH) => m.length,
            _ => 0,
        })
    }
    fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
        let mut m = self.0.borrow_mut();
        m.writes.push((b, o, v));
        if b == Block::Rmb && o == CODE_LENGTH {
            m.length = v;
        }
        Ok(())
    }
    fn stage_mba(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn stage_metadata(&mut self, _: Range, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn stage_segment(&mut self, s: &Segment) -> Result<()> {
        self.0.borrow_mut().staged.push(s.index);
        Ok(())
    }
    fn assign(&mut self, p: &Assignment) -> Result<()> {
        let mut m = self.0.borrow_mut();
        m.transfers.push((p.range.kind, p.from, p.to));
        if m.fail_assign { Err(Error::Uncertain) } else { Ok(()) }
    }
}
fn fixture() -> (Startup<Adapter>, Rc<RefCell<Fake>>) {
    let f = Rc::new(RefCell::new(Fake::default()));
    f.borrow_mut().status = 1;
    let s =
        unsafe { Startup::new(Adapter(f.clone()), firmware(), Range::private_metadata(0x88000000, 4096).unwrap(), 7) }
            .unwrap();
    (s, f)
}
fn reach(s: &mut Startup<Adapter>, target: Phase, now: &mut u64) {
    for _ in 0..1000 {
        if s.phase() == target {
            return;
        }
        *now += 10;
        let p = s.step(*now);
        assert!(!matches!(p, Progress::Quarantined(_)), "{p:?}");
    }
    panic!("did not reach{target:?}")
}
#[test]
fn assignment_layout_and_fixed_seven_argument_frame() {
    let p = Assignment::new(Range::MPSS, Owners::Hlos, Owners::Shared).unwrap();
    let s = unsafe { p.seal(0x88000000) }.unwrap();
    assert_eq!(s.frame, [0x42000c16, 0x1117, 0x88000040, 16, 0x88000000, 0x880000c0, 0, 0]);
    assert_eq!(&s.plan.bytes[..4], &3u32.to_le_bytes());
    assert_eq!(&s.plan.bytes[64..72], &MPSS_BASE.to_le_bytes());
    assert_eq!(&s.plan.bytes[128..136], &[3, 0, 0, 0, 6, 0, 0, 0]);
    assert_eq!(&s.plan.bytes[152..160], &[15, 0, 0, 0, 6, 0, 0, 0]);
    assert_eq!(&s.plan.bytes[192..200], &4u64.to_le_bytes());
    assert_eq!(&s.plan.bytes[208..216], &48u64.to_le_bytes());
}
#[test]
fn wlan_msa_assignment_matches_ath10k_map_msa_permission() {
    // Linux v6.12 ath10k qmi.c: HLOS -> MSS_MSA RW, WLAN RW, and WLAN_CE RW when nonsecure.
    let range = Range::wlan_msa(WLAN_MSA_BASE + 0x1000, 0x80000).unwrap();
    let s = unsafe { Assignment::new(range, Owners::Hlos, Owners::WlanCe).unwrap().seal(0x88000000) }.unwrap();
    assert_eq!(s.frame, [0x42000c16, 0x1117, 0x88000040, 16, 0x88000000, 0x88000100, 0, 0]);
    assert_eq!(&s.plan.bytes[..8], &[3, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&s.plan.bytes[64..72], &(WLAN_MSA_BASE + 0x1000).to_le_bytes());
    assert_eq!(&s.plan.bytes[72..80], &0x80000u64.to_le_bytes());
    assert_eq!(&s.plan.bytes[128..136], &[15, 0, 0, 0, 6, 0, 0, 0]);
    assert_eq!(&s.plan.bytes[152..160], &[0x18, 0, 0, 0, 6, 0, 0, 0]);
    assert_eq!(&s.plan.bytes[176..184], &[0x19, 0, 0, 0, 6, 0, 0, 0]);
    assert!(s.plan.bytes[184..256].iter().all(|b| *b == 0));
    assert_eq!(&s.plan.bytes[256..264], &4u64.to_le_bytes());
    assert_eq!(&s.plan.bytes[264..272], &0x88000080u64.to_le_bytes());
    assert_eq!(&s.plan.bytes[272..280], &72u64.to_le_bytes());
    let s = unsafe { Assignment::new(range, Owners::Hlos, Owners::Wlan).unwrap().seal(0x88000000) }.unwrap();
    assert_eq!(s.frame[5], 0x880000c0);
    assert_eq!(&s.plan.bytes[152..160], &[0x18, 0, 0, 0, 6, 0, 0, 0]);
    assert!(s.plan.bytes[176..192].iter().all(|b| *b == 0));
    assert_eq!(&s.plan.bytes[208..216], &48u64.to_le_bytes());
    for (base, bytes) in [(WLAN_MSA_BASE - 4096, 8192), (WLAN_MSA_BASE + 0xff000, 8192), (WLAN_MSA_BASE + 1, 4096), (WLAN_MSA_BASE, 0)] {
        assert_eq!(Range::wlan_msa(base, bytes), Err(Error::Range));
    }
    for (r, from, to) in [
        (range, Owners::Hlos, Owners::Q6),
        (range, Owners::Wlan, Owners::Hlos),
        (range, Owners::Hlos, Owners::Shared),
        (Range::MPSS, Owners::Hlos, Owners::Wlan),
        (Range::MBA, Owners::Hlos, Owners::WlanCe),
    ] {
        assert_eq!(Assignment::new(r, from, to), Err(Error::State));
    }
}
#[test]
fn assignment_uncertainty_forbids_retry_and_widening() {
    let mut p = unsafe { Protected::fresh_hlos(Range::MBA) };
    p.begin(Owners::Q6).unwrap();
    assert_eq!(p.begin(Owners::Q6), Err(Error::State));
    assert_eq!(p.complete(0, 1), Err(Error::Uncertain));
    assert_eq!(p.owners(), Owners::Quarantined);
    assert_eq!(p.begin(Owners::Hlos), Err(Error::State));
    assert_eq!(Assignment::new(Range::MBA, Owners::Hlos, Owners::Shared), Err(Error::State));
    assert!(unsafe { Range::private_metadata(MPSS_BASE, 4096) }.is_err());
    assert!(unsafe { Range::private_metadata(0xfffff000, 8192) }.is_err());
}
#[test]
fn full_source_sequence_waits_for_auth_and_fresh_ready_before_handover() {
    let (mut s, m) = fixture();
    let mut now = 0;
    assert_eq!(s.signal(7, Event::Ready), Err(Error::State));
    reach(&mut s, Phase::MetadataAuth, &mut now);
    assert_eq!(s.signal(6, Event::Ready), Err(Error::Epoch));
    s.signal(7, Event::Handover).unwrap();
    s.signal(7, Event::Ready).unwrap();
    assert!(s.proxy_retained());
    m.borrow_mut().status = 3;
    reach(&mut s, Phase::ImageAuth, &mut now);
    assert!(s.proxy_retained());
    assert_eq!(m.borrow().staged, [2, 3]);
    assert_eq!(s.owners(), [Owners::Q6, Owners::Q6, Owners::Hlos]);
    m.borrow_mut().status = 4;
    reach(&mut s, Phase::Running, &mut now);
    assert!(s.proxy_retained());
    assert_eq!(s.step(now + 1), Progress::Running);
    assert!(!s.proxy_retained());
    assert_eq!(s.owners(), [Owners::Hlos, Owners::Q6, Owners::Hlos]);
    let m = m.borrow();
    assert_eq!(
        m.powers,
        [
            Power::PrepareEpoch,
            Power::ProxyDomainsTurbo,
            Power::ProxyClocks,
            Power::ResetClocks,
            Power::DeassertReset,
            Power::ActiveClocks,
            Power::ReleaseProxyAfterHandover
        ]
    );
    assert_eq!(
        m.transfers,
        [
            (Kind::Mpss, Owners::Hlos, Owners::Q6),
            (Kind::Mba, Owners::Hlos, Owners::Q6),
            (Kind::Metadata, Owners::Hlos, Owners::Q6),
            (Kind::Metadata, Owners::Q6, Owners::Hlos),
            (Kind::Mpss, Owners::Q6, Owners::Hlos),
            (Kind::Mpss, Owners::Hlos, Owners::Shared),
            (Kind::Mpss, Owners::Shared, Owners::Q6),
            (Kind::Mba, Owners::Q6, Owners::Hlos)
        ]
    );
    let lengths: Vec<_> =
        m.writes.iter().filter(|(b, o, _)| *b == Block::Rmb && *o == CODE_LENGTH).map(|v| v.2).collect();
    assert_eq!(lengths, [0, 4096, 12288]);
}
#[test]
fn stalled_auth_quarantines_without_proxy_release() {
    let (mut s, m) = fixture();
    let mut now = 0;
    reach(&mut s, Phase::MetadataAuth, &mut now);
    s.signal(7, Event::Handover).unwrap();
    assert!(matches!(s.step(now + 1_000_001), Progress::Quarantined(Error::Deadline)));
    assert!(s.proxy_retained());
    assert_eq!(s.owners(), [Owners::Quarantined; 3]);
    assert!(!m.borrow().powers.contains(&Power::ReleaseProxyAfterHandover));
    drop(s);
    assert_eq!(m.borrow().drops, 0);
}
#[test]
fn fatal_or_assignment_error_never_retries_or_hands_off() {
    let (mut s, m) = fixture();
    let mut now = 0;
    reach(&mut s, Phase::MpssToQ6, &mut now);
    m.borrow_mut().fail_assign = true;
    assert_eq!(s.step(now + 1), Progress::Quarantined(Error::Uncertain));
    assert_eq!(m.borrow().transfers.len(), 1);
    s.step(now + 2);
    assert_eq!(m.borrow().transfers.len(), 1);
    let (mut s, _) = fixture();
    s.step(1);
    assert_eq!(s.signal(7, Event::Fatal), Err(Error::Uncertain));
    assert_eq!(s.phase(), Phase::Quarantined);
}
#[test]
fn ready_without_authentication_cannot_reach_running() {
    let (mut s, m) = fixture();
    let mut now = 0;
    reach(&mut s, Phase::MetadataAuth, &mut now);
    m.borrow_mut().status = 3;
    s.signal(7, Event::Ready).unwrap();
    reach(&mut s, Phase::ImageAuth, &mut now);
    assert!(matches!(s.step(now + 1000), Progress::Waiting { .. }));
    assert_ne!(s.phase(), Phase::Running);
    m.borrow_mut().status = (-7i32) as u32;
    assert_eq!(s.step(now + 2000), Progress::Quarantined(Error::Remote(-7)));
}
#[test]
fn cold_drop_releases_but_started_drop_retains_backend() {
    let (s, m) = fixture();
    drop(s);
    assert_eq!(m.borrow().drops, 1);
    let (mut s, m) = fixture();
    s.step(1);
    drop(s);
    assert_eq!(m.borrow().drops, 0);
}
#[test]
fn reset_uses_actual_stock_pdc_bit_and_minimum_settle() {
    use crate::reset::{self, Register::*};
    struct ResetBus {
        pdc: u32,
        writes: Vec<(reset::Register, u32)>,
    }
    impl reset::Registers for ResetBus {
        fn read(&mut self, r: reset::Register) -> Result<u32> {
            assert_eq!(r, PdcSync);
            Ok(self.pdc)
        }
        fn write(&mut self, r: reset::Register, v: u32) -> Result<()> {
            if r == PdcSync {
                self.pdc = v;
            }
            self.writes.push((r, v));
            Ok(())
        }
    }
    let mut b = ResetBus { pdc: 1 << 8, writes: Vec::new() };
    let mut r = unsafe { reset::Reset::new() };
    for t in [0, 1, 2] {
        r.step(&mut b, t).unwrap();
    }
    assert_eq!(r.step(&mut b, 203), Ok(reset::Progress::Waiting(204)));
    r.step(&mut b, 204).unwrap();
    r.step(&mut b, 205).unwrap();
    assert_eq!(r.step(&mut b, 406), Ok(reset::Progress::Waiting(407)));
    for t in [407, 408, 409, 410] {
        r.step(&mut b, t).unwrap();
    }
    assert_eq!(
        b.writes,
        [
            (PdcSync, (1 << 8) | (1 << 9)),
            (AltReset, 1),
            (MssRestart, 1),
            (MssRestart, 0),
            (AltReset, 0),
            (PdcSync, 1 << 8)
        ]
    );
    assert_eq!(r.phase(), reset::Phase::Complete);
}

#[test]
fn smp2p_wire_and_bounds_match_modem_edge() {
    use crate::smp2p::*;
    let mut b = outbound_image();
    b[8..12].copy_from_slice(&1u32.to_le_bytes()); // remote1 -> APPS0
    b[20..36].fill(0);
    b[20..32].copy_from_slice(b"slave-kernel");
    b[36..40].copy_from_slice(&6u32.to_le_bytes());
    let s = Snapshot::parse(&b).unwrap().unwrap();
    assert_eq!(s.slave_kernel, Some(6));
    b[14..16].copy_from_slice(&17u16.to_le_bytes());
    assert_eq!(Snapshot::parse(&b), Err(Error::Range));
    b[14..16].copy_from_slice(&1u16.to_le_bytes());
    b[20..36].fill(b'x');
    assert_eq!(Snapshot::parse(&b), Err(Error::Format));
    b[4] = 0;
    assert_eq!(Snapshot::parse(&b), Ok(None));
}

#[test]
fn stale_smp2p_ready_is_not_a_fresh_irq() {
    use crate::smp2p::*;
    let ready = Snapshot { features: 1, flags: 0, valid_entries: 1, slave_kernel: Some(6) };
    let mut receiver = unsafe { Receiver::before_boot(7, Some(ready)) }.unwrap();
    let e = receiver.observe(7, Some(ready), 0).unwrap();
    assert!(!e.qualified);
    assert_eq!(e.rising, 0);
    receiver.observe(7, None, 0).unwrap(); // actual publication withdrawal observed
    let e = receiver.observe(7, Some(ready), 0).unwrap();
    assert!(e.qualified);
    assert_eq!(e.rising, 6);
    assert_eq!(e.events()[1], Some(Event::Ready));
    assert_eq!(e.events()[2], Some(Event::Handover));
    let reboot = Snapshot { flags: 1, ..ready };
    let e = receiver.observe(7, Some(reboot), 0).unwrap();
    assert!(e.restart);
    assert_eq!(e.rising, 0);
    assert_eq!(receiver.observe(7, Some(reboot), 0), Err(Error::Uncertain));
}

#[test]
fn proven_absent_smp2p_baseline_and_ssr_ack_are_bounded() {
    use crate::smp2p::*;
    let ready = Snapshot { features: 1, flags: 1, valid_entries: 1, slave_kernel: Some(2) };
    let mut receiver = unsafe { Receiver::before_boot(7, None) }.unwrap();
    assert_eq!(receiver.observe(8, Some(ready), 0), Err(Error::Epoch));
    let e = receiver.observe(7, Some(ready), 0x80).unwrap();
    assert!(e.qualified);
    assert_eq!(e.rising, 2);
    assert_eq!(e.ack_flags, Some(0x82));
    assert_eq!(receiver.observe(7, Some(ready), 0x82).unwrap().ack_flags, None);
}

#[test]
fn volatile_smp2p_scopes_publish_version_last_and_never_write_remote() {
    use crate::{
        smp2p::*,
        smp2p_volatile::{Local, Remote, State},
    };
    #[repr(align(4))]
    struct Backing([u8; ITEM_BYTES]);
    let mut bytes = Backing([0x5a; ITEM_BYTES]);
    let pointer = bytes.0.as_mut_ptr();
    let mut local = unsafe { Local::new(pointer, ITEM_BYTES, &bytes, 7) }.unwrap();
    assert_eq!(local.publish_initial(), Ok(true));
    assert_eq!(local.state(), State::Published);
    let readback: Vec<u8> = (0..ITEM_BYTES).map(|i| unsafe { pointer.add(i).read_volatile() }).collect();
    assert_eq!(readback, outbound_image());
    assert_eq!(local.publish_initial(), Err(Error::State));
    assert_eq!(local.negotiate_features(0), Ok(true));
    assert_eq!(local.negotiate_features(0), Ok(false));
    assert_eq!(local.acknowledge_restart(true), Ok(true));
    assert_eq!(local.acknowledge_restart(true), Ok(false));
    assert_eq!(unsafe { pointer.add(16).cast::<u32>().read_volatile() }, 2);
    drop(local);
    // Emulate remote firmware-owned allocation in ordinary host test memory.
    bytes.0 = outbound_image();
    bytes.0[8..12].copy_from_slice(&1u32.to_le_bytes());
    bytes.0[20..36].fill(0);
    bytes.0[20..32].copy_from_slice(b"slave-kernel");
    bytes.0[36..40].copy_from_slice(&2u32.to_le_bytes());
    let before = bytes.0;
    let remote = unsafe { Remote::new(bytes.0.as_ptr(), ITEM_BYTES, &bytes, 7) }.unwrap();
    assert_eq!(remote.snapshot().unwrap().unwrap().slave_kernel, Some(2));
    assert_eq!(bytes.0, before);
}

#[test]
fn prepared_epoch_skips_already_completed_reset_and_requires_real_auth_ready() {
    let f = Rc::new(RefCell::new(Fake::default()));
    f.borrow_mut().status = 1;
    let mut s = unsafe {
        Startup::from_prepared_epoch(
            Adapter(f.clone()),
            firmware(),
            Range::private_metadata(0x88000000, 4096).unwrap(),
            7,
        )
    }
    .unwrap();
    assert_eq!(s.phase(), Phase::StageMba);
    assert!(s.complete_running().is_err());
    let mut now = 0;
    reach(&mut s, Phase::MetadataAuth, &mut now);
    assert!(f.borrow().powers.is_empty());
    f.borrow_mut().status = 3;
    reach(&mut s, Phase::ImageAuth, &mut now);
    f.borrow_mut().status = 4;
    reach(&mut s, Phase::StartReady, &mut now);
    assert!(matches!(s.step(now + 1), Progress::Waiting { .. }));
    s.signal(7, Event::Ready).unwrap();
    reach(&mut s, Phase::Running, &mut now);
    s.complete_running().unwrap();
}
