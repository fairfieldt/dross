// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use std::collections::VecDeque;

fn request(op: u64, a: u64, b: u64, deadline: u64) -> pmic::Request {
    pmic::Request::decode(&pmic::Request { deadline, op, a, b }.encode()).unwrap()
}

#[test]
fn only_the_four_reads_with_empty_arguments_before_their_deadline() {
    for op in [SAMPLE, STATUS, CAPACITY, THERMOMETRY] {
        assert_eq!(admit(request(op, 0, 0, 10), 9), Ok(op));
        assert_eq!(admit(request(op, 0, 0, 10), 10), Err(Error::TimedOut));
        assert_eq!(admit(request(op, 0x55, 0, 10), 1), Err(Error::InvalidArgs));
        assert_eq!(admit(request(op, 0, 1, 10), 1), Err(Error::InvalidArgs));
    }
    // The spmid ops (a write is 9, bootloader 18) and anything unknown are refused.
    for op in [0, 5, pmic::WRITE, pmic::BOOTLOADER, u64::MAX] {
        assert_eq!(admit(request(op, 0, 0, 10), 1), Err(Error::AccessDenied));
    }
    // A zero deadline never decodes.
    assert!(pmic::Request::decode(&[0; pmic::REQUEST_BYTES]).is_err());
}

#[test]
fn a_sample_packs_and_unpacks_with_signed_fields() {
    for (mv, dc, ma, pct) in [(3667, 312, 45, 4), (3551, -15, -80, 100), (4400, 0, i16::MIN, 0)] {
        let packed = pack_sample(&bq27::Pack { millivolts: mv, decicelsius: dc, milliamps: ma, percent: pct });
        assert_eq!(unpack_sample(packed), Sample { millivolts: mv, decicelsius: dc, milliamps: ma, percent: pct });
    }
    let v = pack_sample(&bq27::Pack { millivolts: 0x0e53, decicelsius: -1, milliamps: -2, percent: 3 });
    assert_eq!(v, 0x0003_fffe_ffff_0e53);
}

/// The gauge at 0x55: answers word reads from a script and counts the CONTROL subcommand writes.
struct Bus {
    reads: VecDeque<(u8, qcom_geni::Result<u16>)>,
    controls: usize,
}
impl I2c for Bus {
    fn write(&mut self, a: u8, b: &[u8]) -> qcom_geni::Result<()> {
        assert_eq!(a, 0x55);
        assert!(matches!(b, [0, 0, 0] | [0, 1, 0]), "only CONTROL_STATUS or DEVICE_TYPE: {b:?}");
        self.controls += 1;
        Ok(())
    }
    fn write_read(&mut self, a: u8, b: &[u8], out: &mut [u8]) -> qcom_geni::Result<()> {
        let (r, w) = self.reads.pop_front().expect("unexpected read");
        assert_eq!((a, b), (0x55, &[r][..]));
        out.copy_from_slice(&w?.to_le_bytes());
        Ok(())
    }
}
fn bus(reads: &[(u8, qcom_geni::Result<u16>)]) -> Bus {
    Bus { reads: reads.iter().copied().collect(), controls: 0 }
}

#[test]
fn the_four_replies_from_the_bq27411() {
    let g = bq27::Gauge::Bq27411;
    // 31.2 C (3043 dK), 3667 mV, +45 mA, 4 %.
    let mut b = bus(&[(2, Ok(3043)), (4, Ok(3667)), (0x10, Ok(45)), (0x1c, Ok(4))]);
    let v = read(g, &mut b, SAMPLE, || panic!("no settle for a sample")).unwrap();
    assert_eq!(unpack_sample(v), Sample { millivolts: 3667, decicelsius: 312, milliamps: 45, percent: 4 });
    let mut b = bus(&[(0, Ok(0x229a)), (6, Ok(0x010e))]);
    let mut settled = false;
    assert_eq!(read(g, &mut b, STATUS, || settled = true), Ok(0x010e_229a));
    assert!(settled && b.controls == 1);
    let mut b = bus(&[(0x0c, Ok(123)), (0x0e, Ok(3300))]);
    assert_eq!(read(g, &mut b, CAPACITY, || {}), Ok(123 | 3300 << 16));
    let mut b = bus(&[(0x3a, Ok(0x25f8)), (0x1e, Ok(3036)), (2, Ok(3036))]);
    assert_eq!(read(g, &mut b, THERMOMETRY, || {}), Ok(0x25f8 | 3036 << 16 | 3036 << 32));
    assert_eq!(b.controls, 0);
}

#[test]
fn a_bad_read_is_an_error_never_a_value() {
    let g = bq27::Gauge::Bq27411;
    let mut b = bus(&[(2, Err(qcom_geni::Error::Nack))]);
    assert_eq!(read(g, &mut b, SAMPLE, || {}), Err(qcom_geni::Error::Nack));
    // Implausible temperature: no sample.
    let mut b = bus(&[(2, Ok(0)), (4, Ok(3667)), (0x10, Ok(0)), (0x1c, Ok(4))]);
    assert_eq!(read(g, &mut b, SAMPLE, || {}), Err(qcom_geni::Error::Malformed));
    assert_eq!(read(g, &mut bus(&[]), 9, || {}), Err(qcom_geni::Error::BadRequest));
    assert_eq!(bus_error(qcom_geni::Error::Nack), Error::NoResources);
}

struct Board {
    pads: [[u32; 3]; 2],
    writes: Vec<(usize, u32)>,
    /// A value to put in pad 1's CTL after this many reads (another writer).
    meddle: Option<(usize, u32)>,
    reads: usize,
    /// What a CTL write leaves (a pad that refuses the mux).
    stuck: bool,
}
impl Pads for Board {
    fn read(&mut self, pad: usize, offset: u32) -> u32 {
        self.reads += 1;
        if let Some((at, value)) = self.meddle {
            if self.reads == at {
                self.pads[1][0] = value;
            }
        }
        self.pads[pad][offset as usize / 4]
    }
    fn write_ctl(&mut self, pad: usize, value: u32) {
        self.writes.push((pad, value));
        if !self.stuck {
            self.pads[pad][0] = value;
        }
    }
}
fn board(ctl: [u32; 2]) -> Board {
    Board { pads: [[ctl[0], 1, 0], [ctl[1], 1, 0]], writes: vec![], meddle: None, reads: 0, stuck: false }
}

#[test]
fn pads_take_qup10_from_idle_gpio_writing_only_what_differs() {
    let mut b = board([0x1001, 4]);
    assert_eq!(activate_pads(&mut b), Ok([(0x1001, 1, 0), (4, 1, 0)]));
    assert_eq!(b.writes, [(0, 0x1004)]);
    // Already active: no writes.
    let mut b = board([4, 4]);
    activate_pads(&mut b).unwrap();
    assert!(b.writes.is_empty());
}

#[test]
fn pads_refuse_a_low_line_an_output_another_function_or_a_change() {
    for (ctl, io, intr) in [(4, 0, 0), (0x204, 1, 0), (8, 1, 0), (4, 1, 1)] {
        let mut b = board([4, 4]);
        b.pads[1] = [ctl, io, intr];
        assert!(matches!(activate_pads(&mut b), Err(PadRefused::Inherited(_))));
        assert!(b.writes.is_empty());
    }
    let mut b = board([1, 1]);
    b.meddle = Some((7, 3));
    assert_eq!(activate_pads(&mut b), Err(PadRefused::Moved(1)));
    let mut b = board([1, 1]);
    b.stuck = true;
    assert!(matches!(activate_pads(&mut b), Err(PadRefused::After(_))));
}
