use crate::{Error, qmi, servreg};
use wcn3990::qrtr::Address;
fn request(name: &[u8], txn: u16) -> alloc::vec::Vec<u8> {
    let mut b = qmi::Builder::new(qmi::Kind::Request, txn, 0x21);
    b.field(1, name).unwrap();
    b.finish()
}
#[test]
fn retained_response_requires_real_publication_and_fresh_ticket() {
    let peer = Address { node: 0, port: 4 };
    let req = request(b"kernel/elf_loader", 0x1234);
    let mut l = servreg::Ledger::new(0);
    let a = l.receive(peer, &req).unwrap().unwrap();
    assert!(!l.drained());
    assert_eq!(l.sent(a), Err(Error::Correlation));
    assert_eq!(l.receive(peer, &req).unwrap(), None);
    let (p, b) = l.begin(a).unwrap();
    assert_eq!(p, peer);
    assert_eq!(b, servreg::domain_list(&req).unwrap());
    assert!(!l.drained());
    assert!(l.begin(a).is_err());
    l.sent(a).unwrap();
    assert!(l.drained());
    let b = l.receive(peer, &req).unwrap().unwrap();
    assert_ne!(a, b);
    assert!(!l.drained());
    assert_eq!(l.sent(a), Err(Error::Correlation));
    l.begin(b).unwrap();
    l.quarantine();
    assert!(!l.drained());
    assert_eq!(l.sent(b), Err(Error::Uncertain));
    assert_eq!(l.receive(peer, &req), Err(Error::Uncertain));
}
#[test]
fn bounded_requests_and_retries_keep_peer_transaction_identity() {
    let peer = Address { node: 0, port: 4 };
    let req = request(b"kernel/elf_loader", 0x1234);
    let mut l = servreg::Ledger::new(0);
    for source in [Address { node: 1, port: 4 }, Address { node: 0, port: 0xffff }, Address { node: 0, port: u32::MAX }]
    {
        assert_eq!(l.receive(source, &req), Err(Error::Correlation));
    }
    for _ in 0..4 {
        let t = l.receive(peer, &req).unwrap().unwrap();
        l.begin(t).unwrap();
        l.sent(t).unwrap();
    }
    assert_eq!(l.receive(peer, &req), Err(Error::Busy));
    assert_eq!(l.receive(peer, &request(b"wlan/fw", 0x1234)), Err(Error::Correlation));
    for txn in 1..8 {
        let t = l.receive(peer, &request(b"kernel/elf_loader", txn)).unwrap().unwrap();
        l.begin(t).unwrap();
        l.sent(t).unwrap();
    }
    assert_eq!(l.receive(peer, &request(b"kernel/elf_loader", 10)), Err(Error::Busy));
    assert!(l.drained());
}
