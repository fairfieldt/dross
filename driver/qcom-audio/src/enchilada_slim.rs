// SPDX-License-Identifier: GPL-2.0-only
//! WCD9340 PGD page window for the fixed Enchilada off check. No physical
//! transport or public arbitrary register operation. Derived from Linux v6.12
//! drivers/slimbus/{messaging,qcom-ngd-ctrl}.c and drivers/mfd/wcd934x.c.
//! A confirmed page selection is a **bus write** (selector only), not a passive
//! GPIO observation. No bus operations are permissible before Gate 1 and
//! exclusive kernel ownership of the already-running NGD and the codec page.
use crate::enchilada_off::{self, NotClear};

/// A single admitted PGD logical address from the exact device enumeration,
/// never the interface device, manager or an address guessed from another boot.
/// The owner serializes the *entire* check against every other bus user.
/// `request` must allocate its own unique TID, check destination, opcode, length
/// and TID on reply, and ignore stale completions. Both operations have bounded
/// deadlines; `change` waits for TX success (including NACK/interrupt errors).
pub trait Pgd {
    type Fault;
    fn change_page(&mut self, frame: [u8; 6]) -> Result<(), Self::Fault>;
    fn request(&mut self, make: impl FnOnce(u8) -> [u8; 6]) -> Result<u8, Self::Fault>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault<E> {
    Bus(E),
    WrongPage,
}

fn element(low: u8) -> [u8; 2] {
    // One-byte slice: size code 0, byte addressing bit 3, 12-bit offset.
    (((0x800 | low as u16) << 4) | 8).to_le_bytes()
}
fn read(la: u8, low: u8, tid: u8) -> [u8; 6] {
    let [a, b] = element(low);
    [6, 0x60, la, tid, a, b]
}
/// Select a page only as needed. Read the selector back through an independent
/// REQUEST_VALUE before reading *any* address in a newly selected page. If
/// selection failed, a read of the same low byte on a different page might be
/// signal-dependent. Never accept a page cached from a previous call.
pub fn check<P: Pgd>(pgd: &mut P, la: u8) -> Result<(), NotClear<Fault<P::Fault>>> {
    let mut selected = None;
    enchilada_off::check_config(|reg| {
        let page = (reg >> 8) as u8;
        if selected != Some(page) {
            let [a, b] = element(0);
            pgd.change_page([6, 0x68, la, a, b, page]).map_err(Fault::Bus)?;
            if pgd.request(|tid| read(la, 0, tid)).map_err(Fault::Bus)? != page {
                return Err(Fault::WrongPage);
            }
            selected = Some(page);
        }
        pgd.request(|tid| read(la, reg as u8, tid)).map_err(Fault::Bus)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    #[derive(Default)]
    struct Wire {
        page: u8,
        reads: Vec<u16>,
        changes: Vec<u8>,
        wrong: bool,
        n: usize,
        fail: Option<usize>,
    }
    impl Wire {
        fn step(&mut self) -> Result<(), ()> {
            let n = self.n;
            self.n += 1;
            if self.fail == Some(n) { Err(()) } else { Ok(()) }
        }
    }
    impl Pgd for Wire {
        type Fault = ();
        fn change_page(&mut self, frame: [u8; 6]) -> Result<(), ()> {
            self.step()?;
            assert_eq!(&frame[..5], &[6, 0x68, 0x19, 8, 0x80]);
            self.page = frame[5];
            self.changes.push(self.page);
            Ok(())
        }
        fn request(&mut self, make: impl FnOnce(u8) -> [u8; 6]) -> Result<u8, ()> {
            self.step()?;
            let frame = make(0x53);
            assert_eq!(&frame[..4], &[6, 0x60, 0x19, 0x53]);
            let ec = u16::from_le_bytes([frame[4], frame[5]]);
            assert_eq!(ec & 0xf00f, 0x8008);
            let low = (ec >> 4) as u8;
            if low == 0 {
                Ok(if self.wrong { 0xff } else { self.page })
            } else {
                self.reads.push((u16::from(self.page) << 8) | u16::from(low));
                Ok(0)
            }
        }
    }
    #[test]
    fn only_whitelisted_registers_and_page_switches() {
        let mut w = Wire::default();
        check(&mut w, 0x19).unwrap();
        assert_eq!(w.changes, [6, 10, 2]);
        assert_eq!(w.reads, enchilada_off::PLAN.map(|(r, _)| r));
        assert_eq!(w.n, 26);
    }
    #[test]
    fn never_reads_other_page_or_continues_after_a_failed_transfer() {
        let mut w = Wire { wrong: true, ..Wire::default() };
        assert_eq!(check(&mut w, 0x19), Err(NotClear::Unreadable(0x622, Fault::WrongPage)));
        assert!(w.reads.is_empty());
        for n in 0..26 {
            let mut w = Wire { fail: Some(n), ..Wire::default() };
            assert!(check(&mut w, 0x19).is_err());
            assert_eq!(w.n, n + 1);
        }
    }
}
