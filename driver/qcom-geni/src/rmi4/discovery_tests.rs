use super::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, vec::Vec};
#[derive(Default)]
struct Wire {
    packets: BTreeMap<(u8, usize), Vec<u8>>,
    reads: Vec<(u8, usize)>,
    writes: Vec<Vec<u8>>,
    fail: Option<usize>,
}
#[derive(Clone)]
struct Bus(Rc<RefCell<Wire>>);
impl I2c for Bus {
    fn write(&mut self, a: u8, b: &[u8]) -> Result<()> {
        assert_eq!(a, 0x20);
        assert_eq!(b, [0xff, 0]);
        self.0.borrow_mut().writes.push(b.to_vec());
        Ok(())
    }
    fn write_read(&mut self, a: u8, b: &[u8], r: &mut [u8]) -> Result<()> {
        assert_eq!(a, 0x20);
        assert_eq!(b.len(), 1);
        assert!(r.len() <= 512);
        let mut w = self.0.borrow_mut();
        let i = w.reads.len();
        w.reads.push((b[0], r.len()));
        if w.fail == Some(i) {
            return Err(Error::Nack);
        }
        r.copy_from_slice(w.packets.get(&(b[0], r.len())).ok_or(Error::BadRequest)?);
        Ok(())
    }
}
fn identity() -> Functions {
    retained_functions(
        &[[0x23, 0, 0x0c, 0, 0x41, 0x34], [0x2b, 0x22, 0x0d, 6, 1, 1], [0x4a, 0, 0x13, 8, 1, 0x12], [0; 6]],
        b"S3706B\0\0",
    )
    .unwrap()
}
fn good() -> (Transport<Bus>, Rc<RefCell<Wire>>) {
    let w = Rc::new(RefCell::new(Wire::default()));
    {
        let mut v = w.borrow_mut();
        for (a, b) in [
            (6, vec![0x81]),
            (0x4a, vec![1]),
            (0x4b, vec![2]),
            (0x4c, vec![2, 1]),
            (0x4d, vec![1, 1]),
            (0x4e, vec![4]),
            (0x4f, vec![4, 0, 1, 0x10]),
            (0x50, vec![4, 1, 3, 1]),
            (0x51, vec![3]),
            (0x52, vec![5, 2, 0x80]),
            (0x53, vec![80, 0xff, 7, 2, 1]),
            (0x13, vec![0x38, 4, 0xe8, 8]),
            (0x14, vec![0, 0, 0]),
        ] {
            v.packets.insert((a, b.len()), b);
        }
    }
    (Transport::new(Bus(w.clone())), w)
}
#[test]
fn readonly_discovery_derives_live_packet_offsets_and_no_report_reads() {
    let (mut bus, w) = good();
    let d = discover(&mut bus, identity()).unwrap();
    assert_eq!((d.max_x, d.max_y, d.objects), (1080, 2280, 10));
    assert_eq!(d.control8.offset, 0);
    assert_eq!(d.control20.unwrap().offset, 1);
    assert_eq!(d.data1.offset, 0);
    assert_eq!(d.data1.size, 80);
    assert_eq!(d.data15.unwrap().offset, 1);
    assert_eq!(w.borrow().writes, [vec![0xff, 0]]);
    assert!(!w.borrow().reads.iter().any(|(a, _)| *a == 8 || *a == 9));
}
#[test]
fn every_wire_failure_stops_without_retry_or_configuration() {
    let (mut b, w) = good();
    discover(&mut b, identity()).unwrap();
    let n = w.borrow().reads.len();
    for i in 0..n {
        let (mut b, w) = good();
        w.borrow_mut().fail = Some(i);
        assert!(discover(&mut b, identity()).is_err());
        assert_eq!(w.borrow().reads.len(), i + 1);
        assert_eq!(w.borrow().writes, [vec![0xff, 0]]);
    }
}
#[test]
fn malformed_metadata_refuses_before_dependent_control_reads() {
    for (addr, size, bad) in [
        (0x4a, 1, vec![0]),
        (0x4b, 1, vec![36]),
        (0x4c, 2, vec![0, 1]),
        (0x50, 4, vec![16, 1, 3, 1]),
        (0x53, 5, vec![88, 0xff, 7, 2, 1]),
        (0x53, 5, vec![80, 0xfb, 7, 2, 1]),
    ] {
        let (mut b, w) = good();
        w.borrow_mut().packets.insert((addr, size), bad);
        assert!(discover(&mut b, identity()).is_err());
        assert!(!w.borrow().reads.iter().any(|(a, _)| *a == 0x13));
    }
    for max in [[0, 0, 1, 0], [0, 0x10, 1, 0]] {
        let (mut b, w) = good();
        w.borrow_mut().packets.insert((0x13, 4), max.to_vec());
        assert!(discover(&mut b, identity()).is_err());
        assert!(!w.borrow().reads.iter().any(|(a, _)| *a == 0x14));
    }
}
#[test]
fn retained_identity_and_address_boundary_are_not_caller_reconstruction() {
    assert!(retained_functions(&[[0; 6]], b"S3320ABC").is_err());
    assert!(retained_functions(&[[0; 6]], b"S3706B\0\0").is_err());
    assert!(packet_address(0x100, 0).is_err());
    assert!(packet_address(0xfe, 1).is_err());
    assert!(packet_address(0xffff, 1).is_err());
}

#[test]
fn failure_diagnostics_preserve_only_already_read_metadata_without_extra_wire_io() {
    let (mut bus, w) = good();
    w.borrow_mut().packets.insert((0x4a, 1), vec![0]);
    let mut trace = Trace::new();
    assert!(discover_traced(&mut bus, identity(), &mut trace).is_err());
    assert_eq!(trace.stage, ReadStage::Query0);
    assert_eq!(trace.query0, Some(0));
    assert_eq!(w.borrow().reads, [(6, 1), (0x4a, 1)]);
    assert!(!trace.presence_read.iter().any(|v| *v));
    let (mut bus, w) = good();
    w.borrow_mut().packets.insert((0x53, 5), vec![88, 0xff, 7, 2, 1]);
    let mut trace = Trace::new();
    assert!(discover_traced(&mut bus, identity(), &mut trace).is_err());
    assert_eq!(trace.stage, ReadStage::Layout);
    assert!(trace.structure_read.iter().all(|v| *v));
    assert_eq!(&trace.descriptors[2].structure[..5], &[88, 0xff, 7, 2, 1]);
    assert_eq!(trace.control8_bytes, 0);
    assert!(!w.borrow().reads.iter().any(|(a, _)| *a == 0x13));
    let (mut bus, w) = good();
    w.borrow_mut().packets.insert((0x13, 4), vec![0, 0, 1, 0]);
    let mut trace = Trace::new();
    assert!(discover_traced(&mut bus, identity(), &mut trace).is_err());
    assert_eq!(trace.stage, ReadStage::Control8);
    assert_eq!(trace.control8_bytes, 4);
    assert_eq!(&trace.control8[..4], &[0, 0, 1, 0]);
    assert_eq!(trace.control20_bytes, 0);
}

/// The identity wire of a freshly reset S3706B: page 0's PDT (F34, F01, F12, end), F01 status 0x81 and its product.
fn identity_bus() -> (Bus, Rc<RefCell<Wire>>) {
    let w = Rc::new(RefCell::new(Wire::default()));
    {
        let mut v = w.borrow_mut();
        for (a, b) in [
            (0xe9, vec![0x23, 0, 0x0c, 0, 0x41, 0x34]),
            (0xe3, vec![0x2b, 0x22, 0x0d, 6, 1, 1]),
            (0xdd, vec![0x4a, 0, 0x13, 8, 1, 0x12]),
            (0xd7, vec![0; 6]),
            (6, vec![0x81]),
            (0x36, b"S3706B\0\0".to_vec()),
        ] {
            v.packets.insert((a, b.len()), b);
        }
    }
    (Bus(w.clone()), w)
}
#[test]
fn identity_reads_the_pdt_status_and_product_after_selecting_page_zero_only() {
    let (mut bus, w) = identity_bus();
    let id = identify(&mut bus).unwrap();
    assert_eq!((id.count, id.status, &id.product), (4, 0x81, b"S3706B\0\0"));
    assert_eq!(retained_functions(&id.descriptors[..id.count], &id.product).unwrap().f12.query, 0x4a);
    assert_eq!(w.borrow().writes, [vec![0xff, 0]]);
    assert_eq!(w.borrow().reads, [(0xe9, 6), (0xe3, 6), (0xdd, 6), (0xd7, 6), (6, 1), (0x36, 8)]);
}
#[test]
fn identity_refuses_a_missing_f01_a_faulted_status_and_a_blank_product() {
    let (mut bus, w) = identity_bus();
    w.borrow_mut().packets.insert((0xe3, 6), vec![0; 6]);
    assert_eq!(identify(&mut bus), Err(Error::Unsupported));
    for status in [0x41, 0x86] {
        let (mut bus, w) = identity_bus();
        w.borrow_mut().packets.insert((6, 1), vec![status]);
        assert_eq!(identify(&mut bus), Err(Error::DeviceReset));
    }
    for blank in [[0u8; 8], [0xff; 8]] {
        let (mut bus, w) = identity_bus();
        w.borrow_mut().packets.insert((0x36, 8), blank.to_vec());
        assert_eq!(identify(&mut bus), Err(Error::Malformed));
    }
}
