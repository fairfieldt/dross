use crate::{Error, qmi, servreg};
use crate::qrtr::Address;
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

#[test]
fn query_diagnostics_classify_actual_response_and_require_its_sent_receipt() {
    for (name,kind) in [(b"kernel/elf_loader".as_slice(),servreg::QueryName::ElfLoader),
        (b"tms/servreg".as_slice(),servreg::QueryName::Servreg),(b"wlan/fw".as_slice(),servreg::QueryName::WlanFw)] {
        let mut l=servreg::Ledger::new(0); assert_eq!(l.last_query(),None);
        let t=l.receive(Address{node:0,port:9},&request(name,17)).unwrap().unwrap();
        let q=l.last_query().unwrap(); assert_eq!(q.name,kind); assert_eq!(q.unknown_hash,0); assert_eq!(q.unknown_prefix,None);
        assert_eq!((q.name_bytes,q.transaction,q.peer_node,q.peer_port),(name.len()as u16,17,0,9));
        assert_eq!((q.offset,q.domains,q.instance,q.sent),(None,1,Some(180),false));
        l.begin(t).unwrap(); assert!(!l.last_query().unwrap().sent); l.sent(t).unwrap();
        assert!(l.last_query().unwrap().sent);
        let fresh=l.receive(Address{node:0,port:9},&request(name,17)).unwrap().unwrap();
        assert!(!l.last_query().unwrap().sent); assert_eq!(l.sent(t),Err(Error::Correlation));
        assert!(!l.last_query().unwrap().sent); l.begin(fresh).unwrap(); l.sent(fresh).unwrap();
        assert!(l.last_query().unwrap().sent);
    }
}
#[test]
fn unknown_query_name_is_hashed_not_logged_and_zero_domains_remain_truthful() {
    let mut l=servreg::Ledger::new(0);
    let mut b=qmi::Builder::new(qmi::Kind::Request,42,0x21);b.field(1,b"mystery/service").unwrap();b.field(16,&7u32.to_le_bytes()).unwrap();
    let t=l.receive(Address{node:0,port:77},&b.finish()).unwrap().unwrap();let q=l.last_query().unwrap();
    assert_eq!(q.name,servreg::QueryName::Unknown);assert_eq!(q.unknown_prefix.unwrap().as_bytes(),b"mystery/service");assert_eq!(q.unknown_hash,14379510406895901672);
    assert_eq!((q.transaction,q.peer_port,q.offset,q.domains,q.instance,q.sent),(42,77,Some(7),0,None,false));
    l.begin(t).unwrap();l.sent(t).unwrap();assert!(l.last_query().unwrap().sent);
}

#[test]
fn unknown_prefix_is_capped_and_debug_is_hex_only() {
    let mut l=servreg::Ledger::new(0);
    let name=alloc::vec![0xff;255]; let req=request(&name,1);
    let t=l.receive(Address{node:0,port:8},&req).unwrap().unwrap();
    let q=l.last_query().unwrap(); assert_eq!(q.name_bytes,255);
    let prefix=q.unknown_prefix.unwrap();assert_eq!(prefix.as_bytes(),&[0xff;24]);
    assert_eq!(std::format!("{prefix:?}"),std::format!("0x{}","ff".repeat(24)));
    l.begin(t).unwrap();l.sent(t).unwrap();assert_eq!(l.last_query().unwrap().unknown_prefix,Some(prefix));
}
