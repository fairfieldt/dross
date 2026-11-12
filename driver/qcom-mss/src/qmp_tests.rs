use super::qmp::*;
use crate::{Error, Result};
extern crate std;
use std::{cell::RefCell, rc::Rc, vec, vec::Vec};
#[derive(Default)]
struct Bus {
    words: Vec<u32>,
    writes: Vec<(u32, u32)>,
    reads: Vec<u32>,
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
        let mut b=self.0.borrow_mut();b.reads.push(o);Ok(b.words[o as usize/4])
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
fn fixture() -> (Mailbox<Io>, Rc<RefCell<Bus>>) { fixture_for(Load::ModemLoadOn) }
fn fixture_for(client: Load) -> (Mailbox<Io>, Rc<RefCell<Bus>>) {
    let b = Rc::new(RefCell::new(Bus { words: vec![0; 0x400 / 4], ..Bus::default() }));
    {
        let mut x = b.borrow_mut();
        x.words[..16]
            .copy_from_slice(&[MAGIC, 1, 0, UP, DOWN, UP, DOWN, 128, 0x80, DOWN, DOWN, DOWN, DOWN, 128, 0x100, 0]);
    }
    let m = unsafe { Mailbox::new_for(Io(b.clone()), client) };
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

fn acknowledge(m: &mut Mailbox<Io>, b: &Rc<RefCell<Bus>>, now: u64, client: Load) -> Receipt {
    m.step(now).unwrap(); assert_eq!(m.phase(), Phase::AwaitingAck);
    assert_eq!(m.receipt(client), Err(Error::State));
    assert_eq!(m.step(now + 1).unwrap(), Progress::Waiting);
    b.borrow_mut().words[0x100 / 4] = 0;
    assert_eq!(m.step(now + 2).unwrap(), Progress::Complete);
    m.receipt(client).unwrap()
}
#[test]
fn qmp_two_typed_clients_ack_independently_in_either_order_without_link_reset() {
    for (first, second) in [(Load::ModemLoadOn,Load::AdspLoadOn),(Load::AdspLoadOn,Load::ModemLoadOn)] {
        let (mut m,b)=fixture_for(first); ready(&mut m,&b);
        let a=acknowledge(&mut m,&b,3,first); assert_eq!(a.generation(),1);
        assert_eq!(m.receipt(second),Err(Error::State));
        let count=b.borrow().writes.len();
        assert_eq!(m.begin_checked(second,6,||Ok(())).unwrap(),None);
        // The stale zero left by the first ACK is not the second completion.
        assert_eq!(m.receipt(second),Err(Error::State));
        let c=acknowledge(&mut m,&b,7,second); assert_eq!(c.generation(),2);
        assert_ne!(a,c); assert_eq!(a.client(),first); assert_eq!(c.client(),second);
        m.verify_receipt_checked(a,||Ok(())).unwrap(); m.verify_receipt_checked(c,||Ok(())).unwrap();
        assert!(b.borrow().writes[count..].iter().all(|&(o,_)|(0x100..0x164).contains(&o)),"secondclient reset sharedlink");
        let packet:Vec<_>=b.borrow().words[0x104/4..0x164/4].iter().flat_map(|w|w.to_le_bytes()).collect();
        let expected=if second==Load::ModemLoadOn{MODEM_ON}else{ADSP_ON};
        assert_eq!(&packet[..expected.len()],expected);assert!(packet[expected.len()..].iter().all(|&v|v==0));
        let writes=b.borrow().writes.len();assert_eq!(m.begin_checked(first,10,||Ok(())).unwrap(),Some(a));
        assert_eq!(writes,b.borrow().writes.len());m.verify_on().unwrap();
    }
}
#[test]
fn qmp_receipt_from_another_owner_is_never_adopted() {
    let(mut m,b)=fixture();ready(&mut m,&b);let first=acknowledge(&mut m,&b,3,Load::ModemLoadOn);
    let(mut other,x)=fixture();ready(&mut other,&x);let foreign=acknowledge(&mut other,&x,3,Load::ModemLoadOn);
    assert_eq!(m.verify_receipt_checked(foreign,||Ok(())),Err(Error::State));
    assert_eq!(m.phase(),Phase::On);m.verify_receipt_checked(first,||Ok(())).unwrap();
}
#[test]
fn qmp_second_client_timeout_or_peer_restart_poison_both_receipts() {
    for restart in [false,true] {
        let(mut m,b)=fixture();ready(&mut m,&b);let old=acknowledge(&mut m,&b,3,Load::ModemLoadOn);
        m.begin_checked(Load::AdspLoadOn,6,||Ok(())).unwrap();m.step(7).unwrap();
        let error=if restart{b.borrow_mut().words[0x14/4]=DOWN;b.borrow_mut().words[0x100/4]=0; m.step(8)}else{m.step(1_000_007)};
        assert_eq!(error,Err(if restart{Error::State}else{Error::Deadline}));
        assert_eq!(m.receipt(Load::ModemLoadOn),Err(Error::Uncertain));
        assert_eq!(m.receipt(Load::AdspLoadOn),Err(Error::Uncertain));
        assert_eq!(m.verify_receipt_checked(old,||Ok(())),Err(Error::Uncertain));
        drop(m);assert_eq!(b.borrow().dropped,0);
    }
}
#[test]
fn qmp_checked_guard_refuses_before_effect_and_during_partial_or_length_publication() {
    let(mut m,b)=fixture_for(Load::AdspLoadOn);
    assert_eq!(m.step_checked(0,||Err(Error::Deadline)),Err(Error::Deadline));
    assert!(b.borrow().writes.is_empty());assert_eq!(b.borrow().kicks,0);
    for after_length in [false,true] {
        let(mut m,b)=fixture();ready(&mut m,&b);let old=acknowledge(&mut m,&b,3,Load::ModemLoadOn);
        m.begin_checked(Load::AdspLoadOn,6,||Ok(())).unwrap();let before=b.borrow().writes.len();let kicks=b.borrow().kicks;
        let mut checks=0;
        let result=m.step_checked(7,||{checks+=1;if (after_length&&b.borrow().words[0x100/4]==96)||(!after_length&&checks==15){Err(Error::Deadline)}else{Ok(())}});
        assert_eq!(result,Err(Error::Deadline));let n=b.borrow().writes.len()-before;
        if after_length{assert_eq!(n,25);assert_eq!(b.borrow().words[0x100/4],96)}else{assert!(n>0&&n<24);assert_eq!(b.borrow().words[0x100/4],0)}
        assert_eq!(b.borrow().kicks,kicks);assert_eq!(m.verify_receipt_checked(old,||Ok(())),Err(Error::Uncertain));
        b.borrow_mut().words[0x100/4]=0;assert_eq!(m.step(8),Err(Error::Uncertain));
    }
}
#[test]
fn qmp_old_ack_does_not_allow_an_inherited_pending_new_message() {
    let(mut m,b)=fixture();ready(&mut m,&b);let old=acknowledge(&mut m,&b,3,Load::ModemLoadOn);
    b.borrow_mut().words[0x100/4]=12;let writes=b.borrow().writes.len();
    assert_eq!(m.begin_checked(Load::AdspLoadOn,6,||Ok(())),Err(Error::State));
    assert_eq!(b.borrow().words[0x100/4],12);assert_eq!(b.borrow().writes.len(),writes);
    assert_eq!(m.verify_receipt_checked(old,||Ok(())),Err(Error::Uncertain));
}

#[test]
fn qmp_later_typed_tx_preserves_independent_pending_rx_and_legacy_health() {
    let(mut m,b)=fixture();ready(&mut m,&b);let modem=acknowledge(&mut m,&b,3,Load::ModemLoadOn);
    b.borrow_mut().words[0x80/4]=12;b.borrow_mut().words[0x84/4]=0xcafe1234;
    let reads=b.borrow().reads.len();let writes=b.borrow().writes.len();
    m.verify_on().unwrap();m.begin_checked(Load::AdspLoadOn,6,||Ok(())).unwrap();
    let adsp=acknowledge(&mut m,&b,7,Load::AdspLoadOn);
    m.verify_receipt_checked(modem,||Ok(())).unwrap();m.verify_receipt_checked(adsp,||Ok(())).unwrap();
    assert_eq!(b.borrow().words[0x80/4],12);assert_eq!(b.borrow().words[0x84/4],0xcafe1234);
    assert!(b.borrow().reads[reads..].iter().all(|&o|!(0x80..0x100).contains(&o)));
    assert!(b.borrow().writes[writes..].iter().all(|&(o,_)|(0x100..0x164).contains(&o)));
}
