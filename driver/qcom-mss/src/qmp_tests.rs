use super::qmp::*;
use crate::{Error, Result};
extern crate std;
use std::{cell::RefCell, rc::Rc, vec, vec::Vec};
#[derive(Default)]
struct Bus {
    words: Vec<u32>,
    writes: Vec<(u32, u32)>,
    kicks: u32,
    dropped: u32,
    fail: bool,
}
struct Io(Rc<RefCell<Bus>>);
impl Drop for Io {
    fn drop(&mut self) {
        self.0.borrow_mut().dropped += 1
    }
}
impl Registers for Io {
    fn read32(&mut self, o: u32) -> Result<u32> {
        Ok(self.0.borrow().words[o as usize / 4])
    }
    fn write32(&mut self, o: u32, v: u32) -> Result<()> {
        let mut b = self.0.borrow_mut();
        if b.fail {
            return Err(Error::Backend);
        }
        b.words[o as usize / 4] = v;
        b.writes.push((o, v));
        Ok(())
    }
    fn barrier(&mut self) {}
    fn kick(&mut self) -> Result<()> {
        self.0.borrow_mut().kicks += 1;
        Ok(())
    }
}
fn fixture() -> (Mailbox<Io>, Rc<RefCell<Bus>>) {
    let b = Rc::new(RefCell::new(Bus { words: vec![0; 0x400 / 4], ..Bus::default() }));
    {
        let mut x = b.borrow_mut();
        x.words[..16]
            .copy_from_slice(&[MAGIC, 1, 0, UP, DOWN, UP, DOWN, 128, 0x80, DOWN, DOWN, DOWN, DOWN, 128, 0x100, 0]);
    }
    let m = unsafe { Mailbox::new(Io(b.clone())) };
    (m, b)
}
fn ready(m: &mut Mailbox<Io>, b: &Rc<RefCell<Bus>>) {
    m.step(0).unwrap();
    b.borrow_mut().words[0x28 / 4] = UP;
    m.step(1).unwrap();
    b.borrow_mut().words[0x30 / 4] = UP;
    m.step(2).unwrap();
    assert_eq!(m.phase(), Phase::Ready)
}
#[test]
fn qmp_real_handshake_fixed_message_waits_for_remote_ack() {
    let (mut m, b) = fixture();
    ready(&mut m, &b);
    m.step(3).unwrap();
    assert_eq!(m.phase(), Phase::AwaitingAck);
    assert_eq!(m.step(4).unwrap(), Progress::Waiting);
    let bytes: Vec<_> = b.borrow().words[0x104 / 4..0x164 / 4].iter().flat_map(|w| w.to_le_bytes()).collect();
    assert_eq!(&bytes[..MODEM_ON.len()], MODEM_ON);
    assert!(bytes[MODEM_ON.len()..].iter().all(|v| *v == 0));
    b.borrow_mut().words[0x100 / 4] = 0;
    assert_eq!(m.step(5).unwrap(), Progress::Complete);
    drop(m);
    assert_eq!(b.borrow().dropped, 0)
}
#[test]
fn qmp_pending_or_overlapping_mailbox_is_never_erased() {
    let (mut m, b) = fixture();
    b.borrow_mut().words[0x100 / 4] = 12;
    assert_eq!(m.step(0), Err(Error::State));
    assert!(b.borrow().writes.is_empty());
    let (mut m, b) = fixture();
    b.borrow_mut().words[14] = 0x90;
    assert_eq!(m.step(0), Err(Error::Range));
    assert!(b.borrow().writes.is_empty())
}
#[test]
fn qmp_failed_publication_and_ack_timeout_retain_custody() {
    let (mut m, b) = fixture();
    ready(&mut m, &b);
    b.borrow_mut().fail = true;
    assert_eq!(m.step(3), Err(Error::Backend));
    drop(m);
    assert_eq!(b.borrow().dropped, 0);
    let (mut m, b) = fixture();
    ready(&mut m, &b);
    m.step(3).unwrap();
    assert_eq!(m.step(1_000_003), Err(Error::Deadline));
    drop(m);
    assert_eq!(b.borrow().words[0x100 / 4], 96);
    assert_eq!(b.borrow().dropped, 0)
}
#[test]
fn qmp_peer_restart_cannot_complete_inflight_on_request() {
    let (mut m, b) = fixture();
    ready(&mut m, &b);
    m.step(3).unwrap();
    b.borrow_mut().words[0x14 / 4] = DOWN;
    b.borrow_mut().words[0x100 / 4] = 0;
    assert_eq!(m.step(4), Err(Error::State));
    assert_eq!(m.phase(), Phase::Uncertain)
}
#[test]
fn canonical_bundle_rejects_duplicate_ids_and_hidden_trailing_data() {
    use crate::bundle::Bundle;
    let mut b = vec![0; 74];
    b[..8].copy_from_slice(b"DROSSMSS");
    b[8..12].copy_from_slice(&1u32.to_le_bytes());
    b[12..16].copy_from_slice(&2u32.to_le_bytes());
    b[16..24].copy_from_slice(&74u64.to_le_bytes());
    b[24..26].copy_from_slice(&u16::MAX.to_le_bytes());
    b[32..40].copy_from_slice(&72u64.to_le_bytes());
    b[40..48].copy_from_slice(&1u64.to_le_bytes());
    b[56..64].copy_from_slice(&73u64.to_le_bytes());
    b[64..72].copy_from_slice(&1u64.to_le_bytes());
    assert!(Bundle::parse(&b).is_ok());
    b[48..50].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(Bundle::parse(&b).is_err());
}
