use super::super::discovery::{Descriptor, retained_functions};
use super::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, vec::Vec};
#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Read(u8, usize),
    Write(Vec<u8>),
}
struct Wire {
    packets: BTreeMap<(u8, usize), Vec<u8>>,
    events: Vec<Event>,
    fault: usize,
    after: bool,
    clear: bool,
    drop_event: bool,
    readback0: Option<u8>,
    reset_after_frame: bool,
}
#[derive(Clone)]
struct Bus(Rc<RefCell<Wire>>);
impl I2c for Bus {
    fn write(&mut self, a: u8, b: &[u8]) -> Result<()> {
        assert_eq!(a, 0x20);
        let mut w = self.0.borrow_mut();
        let bad = w.events.len() == w.fault;
        w.events.push(Event::Write(b.to_vec()));
        if !bad || w.after {
            match b {
                [0xff, 0] => {}
                [0x0d, v] => {
                    let readback = w.readback0.unwrap_or(*v & 0x7f);
                    w.packets.insert((0x0d, 1), vec![readback]);
                    if w.clear && !w.drop_event && v & 0x80 != 0 {
                        w.packets.insert((6, 1), vec![0]);
                        w.packets.insert((6, 2), vec![0, 0]);
                    }
                }
                [0x0e, v] => {
                    w.packets.insert((0x0e, 1), vec![*v]);
                }
                _ => panic!("unapproved wire write{b:x?}"),
            }
        }
        if bad { Err(Error::Nack) } else { Ok(()) }
    }
    fn write_read(&mut self, a: u8, b: &[u8], r: &mut [u8]) -> Result<()> {
        assert_eq!(a, 0x20);
        assert_eq!(b.len(), 1);
        let mut w = self.0.borrow_mut();
        let bad = w.events.len() == w.fault;
        w.events.push(Event::Read(b[0], r.len()));
        if bad {
            return Err(Error::Nack);
        }
        r.copy_from_slice(w.packets.get(&(b[0], r.len())).ok_or(Error::BadRequest)?);
        if b[0] == 8 && w.reset_after_frame {
            w.packets.insert((6, 1), vec![0x81]);
        }
        Ok(())
    }
}
fn fixture() -> (Reporting, Transport<FixedBus<Bus>>, Rc<RefCell<Wire>>) {
    let mut p = [0; 35];
    p[..11].copy_from_slice(&[0x22, 0, 0x8f, 0xd4, 0x18, 6, 0, 0, 1, 0x20, 0]);
    let mut s = [0; 512];
    s[..34].copy_from_slice(&[
        0x0f, 0x1f, 0x14, 0x87, 0x12, 8, 0x1f, 0x14, 0xc9, 1, 7, 0x83, 2, 0x1f, 0xeb, 0x14, 3, 3, 4, 5, 3, 7, 10, 0x2f,
        1, 1, 0x1e, 0x1f, 0x10, 1, 4, 1, 8, 1,
    ]);
    let control = Descriptor { presence: p, presence_bytes: 11, structure: s, structure_bytes: 34 };
    let c8 = [0x37, 4, 0xe7, 8, 9, 0x45, 0x5c, 0x44, 0, 0, 0, 0, 0x21, 0x10, 1];
    let d = Discovery {
        functions: retained_functions(
            &[[0x23, 0, 0x0c, 0, 0x41, 0x34], [0x2b, 0x22, 0x0d, 6, 1, 1], [0x4a, 0, 0x13, 8, 1, 0x12], [0; 6]],
            b"S3706B\0\0",
        )
        .unwrap(),
        query0: 1,
        status: 0x81,
        descriptors: [control.clone(), control.clone(), control.clone()],
        control8: control.item(8).unwrap(),
        control8_value: c8,
        control20: Some(control.item(20).unwrap()),
        control20_value: [1, 1, 0],
        data1: super::super::Item { offset: 0, size: 80, subpackets: 0x3ff },
        data15: None,
        max_x: 1079,
        max_y: 2279,
        objects: 10,
    };
    let w = Rc::new(RefCell::new(Wire {
        packets: BTreeMap::from([
            ((0x1b, 3), vec![1, 10, 0]),
            ((0x1d, 1), vec![0xff]),
            ((0x13, 15), c8.to_vec()),
            ((0x19, 3), vec![1, 1, 0]),
            ((6, 1), vec![0x81]),
            ((6, 2), vec![1, 0]),
            ((0x0d, 1), vec![0x63]),
            ((7, 1), vec![7]),
            ((0x0e, 1), vec![0]),
            ((8, 80), vec![0; 80]),
        ]),
        events: vec![],
        fault: usize::MAX,
        after: false,
        clear: true,
        drop_event: false,
        readback0: None,
        reset_after_frame: false,
    }));
    (Reporting::prepare(&d).unwrap(), Transport::new(FixedBus::configuration(Bus(w.clone()))), w)
}
fn controls(w: &Wire) -> Vec<Vec<u8>> {
    w.events
        .iter()
        .filter_map(|e| match e {
            Event::Write(b) if b != &[0xff, 0] => Some(b.clone()),
            _ => None,
        })
        .collect()
}
fn clock() -> impl FnMut() -> Result<u64> {
    let mut n = 0;
    move || {
        n += 1_000_000;
        Ok(n)
    }
}
#[test]
fn actual_layout_prerequisites_and_two_control_writes_seed_even_without_irq() {
    let (mut s, mut b, w) = fixture();
    let r = s.configure(&mut b, clock()).unwrap();
    assert!(r.seed);
    assert_eq!(r.status, 0);
    assert_eq!(r.frame.unwrap().count, 0);
    assert_eq!(s.phase(), Phase::Configured);
    assert_eq!(controls(&w.borrow()), [vec![0x0d, 0xe4], vec![0x0e, 6]]);
    let n = w.borrow().events.len();
    assert_eq!(s.configure(&mut b, clock()), Err(Error::BadRequest));
    assert_eq!(w.borrow().events.len(), n);
}
#[test]
fn unknown_prerequisites_refuse_before_any_f01_write() {
    for (address, n, value) in [
        (0x1b, 3, vec![0, 10, 0]),
        (0x1b, 3, vec![1, 9, 0]),
        (0x1d, 1, vec![0x1f]),
        (0x19, 3, vec![1, 1, 2]),
        (0x13, 15, vec![0; 15]),
    ] {
        let (mut s, mut b, w) = fixture();
        w.borrow_mut().packets.insert((address, n), value);
        assert_eq!(s.configure(&mut b, clock()), Err(Error::Unsupported));
        assert!(controls(&w.borrow()).is_empty());
        assert_eq!(s.phase(), Phase::Faulted);
        let n = w.borrow().events.len();
        assert!(s.configure(&mut b, clock()).is_err());
        assert_eq!(w.borrow().events.len(), n);
    }
}
#[test]
fn every_wire_failure_has_no_retry_rollback_or_fresh_session() {
    let (mut s, mut b, w) = fixture();
    s.configure(&mut b, clock()).unwrap();
    let n = w.borrow().events.len();
    for after in [false, true] {
        for i in 0..n {
            let (mut s, mut b, w) = fixture();
            w.borrow_mut().fault = i;
            w.borrow_mut().after = after;
            assert!(s.configure(&mut b, clock()).is_err(), "op{i}");
            assert_eq!(s.phase(), Phase::Faulted);
            assert_eq!(w.borrow().events.len(), i + 1);
            let old = w.borrow().events.len();
            assert!(s.poll(&mut b).is_err());
            assert_eq!(w.borrow().events.len(), old);
        }
    }
}
#[test]
fn status_one_is_an_event_but_new_unconfigured_or_unknown_faults() {
    let (mut s, mut b, w) = fixture();
    s.configure(&mut b, clock()).unwrap();
    w.borrow_mut().packets.insert((6, 2), vec![1, 0]);
    let mut p = Transport::new(FixedBus::polling(Bus(w.clone())));
    assert_eq!(s.poll(&mut p).unwrap(), Report { max: (1079, 2279), frame: None, status: 1, seed: false });
    for status in [0x81, 0x40, 2, 6, 15] {
        let (mut s, mut b, w) = fixture();
        s.configure(&mut b, clock()).unwrap();
        w.borrow_mut().packets.insert((6, 2), vec![status, 4]);
        let n = w.borrow().events.len();
        let mut p = Transport::new(FixedBus::polling(Bus(w.clone())));
        assert!(s.poll(&mut p).is_err());
        assert_eq!(s.phase(), Phase::Faulted);
        assert!(!w.borrow().events[n..].contains(&Event::Read(8, 80)));
    }
}
#[test]
fn complete_finger_move_empty_lift_and_post_read_reset_are_distinct() {
    let (mut s, mut b, w) = fixture();
    s.configure(&mut b, clock()).unwrap();
    w.borrow_mut().packets.insert((6, 2), vec![1, 4]);
    let mut bytes = vec![0; 80];
    bytes[..8].copy_from_slice(&[1, 0x37, 0xf4, 0xe7, 0xf8, 42, 255, 255]);
    bytes[40..48].copy_from_slice(&[6, 11, 0, 22, 0, 9, 0, 0]);
    bytes[72..80].copy_from_slice(&[3, 255, 255, 255, 255, 255, 255, 255]);
    w.borrow_mut().packets.insert((8, 80), bytes);
    let mut p = Transport::new(FixedBus::polling(Bus(w.clone())));
    let f = s.poll(&mut p).unwrap().frame.unwrap();
    assert_eq!(f.count, 2);
    assert_eq!((f.contacts[0].id, f.contacts[0].x, f.contacts[0].y), (0, 1079, 2279));
    assert_eq!(f.contacts[1].id, 5);
    w.borrow_mut().packets.insert((8, 80), vec![0; 80]);
    assert_eq!(s.poll(&mut p).unwrap().frame.unwrap().count, 0);
    w.borrow_mut().reset_after_frame = true;
    assert_eq!(s.poll(&mut p), Err(Error::DeviceReset));
    assert_eq!(s.phase(), Phase::Faulted);
}
#[test]
fn bounded_configure_wait_and_guard_clock_failure_never_repeat_control_writes() {
    let (mut s, mut b, w) = fixture();
    w.borrow_mut().clear = false;
    assert_eq!(s.configure(&mut b, clock()), Err(Error::Timeout));
    assert_eq!(controls(&w.borrow()), [vec![0x0d, 0xe4]]);
    let (mut s, mut b, w) = fixture();
    assert_eq!(s.configure(&mut b, || Err(Error::Timeout)), Err(Error::Timeout));
    assert_eq!(controls(&w.borrow()), [vec![0x0d, 0xe4]]);
}
#[test]
fn fixed_bus_denies_f12_controls_other_pages_and_unsequenced_f01_writes() {
    let (_, _, w) = fixture();
    let mut b = FixedBus::configuration(Bus(w.clone()));
    for bytes in [vec![0xff, 1], vec![0x1b, 0xff], vec![0x1d, 0xff], vec![0x0d, 0x84], vec![0x0e, 6]] {
        assert!(b.write(0x20, &bytes).is_err())
    }
    assert!(w.borrow().events.is_empty());
    let mut p = FixedBus::polling(Bus(w.clone()));
    assert!(p.write(0x20, &[0x0d, 0x84]).is_err());
    assert!(p.write_read(0x20, &[0x1b], &mut [0; 3]).is_err());
    assert!(w.borrow().events.is_empty());
}
#[test]
fn stale_inactive_coordinates_are_ignored_but_forwarded_geometry_is_bounded() {
    let mut b = [255; 80];
    for slot in b.chunks_exact_mut(8) {
        slot[0] = 0
    }
    assert_eq!(decode_s3706(&b, 1079, 2279).unwrap().count, 0);
    for t in [2, 3, 4, 7, 8, 10, 11, 12, 13] {
        b[0] = t;
        assert_eq!(decode_s3706(&b, 1079, 2279).unwrap().count, 0);
    }
    b[0] = 1;
    assert_eq!(decode_s3706(&b, 1079, 2279), Err(Error::Malformed));
    b[0] = 5;
    assert_eq!(decode_s3706(&b, 1079, 2279), Err(Error::Malformed));
}

#[test]
fn configured_ra_zero_readback_and_status_are_independent_mandatory_proofs() {
    let (mut s, mut b, w) = fixture();
    w.borrow_mut().packets.insert((0x0d, 1), vec![0]);
    s.configure(&mut b, clock()).unwrap();
    assert_eq!(controls(&w.borrow()), [vec![0x0d, 0x84], vec![0x0e, 6]]);
    assert_eq!(s.trace.expected0, Some(0x84));
    assert_eq!(s.trace.expected_readback, Some(4));
    assert_eq!(s.trace.readback0, Some(4));
    for bit in 0..8 {
        let (mut s, mut b, w) = fixture();
        w.borrow_mut().readback0 = Some(0x64 ^ (1 << bit));
        assert!(s.configure(&mut b, clock()).is_err());
        assert_eq!(s.trace.stage, Stage::ControlReadback);
        assert_eq!(controls(&w.borrow()), [vec![0x0d, 0xe4]]);
        assert!(!w.borrow().events.contains(&Event::Read(7, 1)));
        assert_eq!(s.phase(), Phase::Faulted);
    }
    let (mut s, mut b, w) = fixture();
    w.borrow_mut().drop_event = true;
    assert_eq!(s.configure(&mut b, clock()), Err(Error::Timeout));
    assert_eq!(s.trace.readback0, Some(0x64));
    assert_eq!(controls(&w.borrow()), [vec![0x0d, 0xe4]]);
    assert!(!w.borrow().events.contains(&Event::Read(7, 1)));
}
#[test]
fn the_6t_panel_reports_rows_past_the_6s_and_other_maxima_are_refused() {
    // One finger at x 540, y 2330: below the 6's last row, inside the 6T's.
    let (x, y) = (540u16, 2330u16);
    let mut b = [0; 80];
    b[..8].copy_from_slice(&[1, x as u8, (x >> 8) as u8, y as u8, (y >> 8) as u8, 30, 0, 0]);
    assert_eq!(decode_s3706(&b, 1079, 2279), Err(Error::Malformed));
    let f = decode_s3706(&b, 1079, 2339).unwrap();
    assert_eq!((f.count, f.contacts[0].x, f.contacts[0].y), (1, x, y));
    assert_eq!(decode_s3706(&b, 1079, 2399), Err(Error::Malformed));
    assert_eq!(decode_s3706(&b, 1439, 2339), Err(Error::Malformed));
}
