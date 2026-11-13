use qcom_rmtfs::{
    image::Images,
    plan::{BUFFER_BYTES, Geometry},
    service::Service,
    wire::Path,
};
use wcn3990::{
    Error, Result,
    file_service::{self as f, Memory, Services},
    qmi::{Builder, Kind, Message},
    qrtr::Address,
};
struct Ram {
    data: Vec<u8>,
    ops: Vec<(bool, usize, usize)>,
    fail: usize,
    end_fail: bool,
}
impl Ram {
    fn new() -> Self {
        Self { data: vec![0; BUFFER_BYTES], ops: vec![], fail: usize::MAX, end_fail: false }
    }
}
impl Memory for Ram {
    fn begin(&mut self) -> Result<()> {
        Ok(())
    }
    fn read(&mut self, o: usize, b: &mut [u8]) -> Result<()> {
        self.ops.push((false, o, b.len()));
        if self.ops.len() == self.fail {
            return Err(Error::Uncertain);
        }
        b.copy_from_slice(&self.data[o..o + b.len()]);
        Ok(())
    }
    fn write(&mut self, o: usize, b: &[u8]) -> Result<()> {
        self.ops.push((true, o, b.len()));
        if self.ops.len() == self.fail {
            return Err(Error::Uncertain);
        }
        self.data[o..o + b.len()].copy_from_slice(b);
        Ok(())
    }
    fn end(&mut self) -> Result<()> {
        if self.end_fail { Err(Error::Uncertain) } else { Ok(()) }
    }
}
fn peer() -> Address {
    Address { node: 0, port: 9 }
}
fn service() -> Service {
    let mut s = Service::new(
        Geometry::new(0x90001000).unwrap(),
        Images::new(core::array::from_fn(|i| vec![(i + 1) as u8; 512])).unwrap(),
    )
    .unwrap();
    s.bind(0).unwrap();
    s
}
fn req(tx: u16, id: u16, fields: &[(u8, &[u8])]) -> Vec<u8> {
    let mut b = Builder::new(Kind::Request, tx, id);
    for (t, v) in fields {
        b.field(*t, v).unwrap()
    }
    b.finish()
}
fn open(tx: u16, p: Path) -> Vec<u8> {
    req(tx, 1, &[(1, p.name())])
}
fn io(tx: u16, caller: u32, write: bool, address: u32) -> Vec<u8> {
    let mut entry = vec![1];
    for n in [0, address, 1] {
        entry.extend(n.to_le_bytes())
    }
    req(tx, 3, &[(1, &caller.to_le_bytes()), (2, &[write as u8]), (3, &entry), (4, &[1])])
}
fn execute(s: &mut Service, ram: &mut Ram, b: &[u8]) -> Vec<u8> {
    s.receive(f::RMTFS_PORT, peer(), b).unwrap();
    let p = s.poll(ram).unwrap().unwrap();
    assert!(!s.drained());
    assert!(s.poll(ram).unwrap().is_none());
    s.sent(p.ticket).unwrap();
    p.bytes
}
fn caller(s: &mut Service, ram: &mut Ram) -> u32 {
    let b = execute(s, ram, &open(1, Path::Fs1));
    u32::from_le_bytes(Message::parse(&b).unwrap().required(16).unwrap().try_into().unwrap())
}
#[test]
fn real_ram_read_write_commit_and_rfsa_receipt() {
    let mut s = service();
    let mut r = Ram::new();
    let c = caller(&mut s, &mut r);
    assert!(r.ops.is_empty());
    execute(&mut s, &mut r, &io(2, c, false, 0x90001400));
    assert_eq!(&r.data[1024..1536], &[1; 512]);
    assert_eq!(r.ops, vec![(true, 1024, 512), (false, 1024, 512)]);
    r.data[1024..1536].fill(9);
    execute(&mut s, &mut r, &io(3, c, true, 0x90001400));
    r.data[1024..1536].fill(0);
    execute(&mut s, &mut r, &io(4, c, false, 0x90001400));
    assert_eq!(&r.data[1024..1536], &[9; 512]);
    let b = req(1, 0x23, &[(1, &1u32.to_le_bytes()), (2, &(BUFFER_BYTES as u32).to_le_bytes())]);
    s.receive(f::RFSA_PORT, Address { node: 0, port: 10 }, &b).unwrap();
    let reply = s.poll(&mut r).unwrap().unwrap();
    assert_eq!(
        u64::from_le_bytes(Message::parse(&reply.bytes).unwrap().required(16).unwrap().try_into().unwrap()),
        0x90001000
    );
    assert!(!s.drained());
    s.sent(reply.ticket).unwrap();
    assert!(s.drained());
}
#[test]
fn invalid_caller_range_peer_transaction_no_payload_access() {
    for kind in 0..4 {
        let mut s = service();
        let mut r = Ram::new();
        let c = caller(&mut s, &mut r);
        let b = io(
            if kind == 2 { 1 } else { 2 },
            if kind == 0 { c + 1 } else { c },
            true,
            if kind == 1 { 0x90000fff } else { 0x90001000 },
        );
        let p = if kind == 3 { Address { node: 1, port: 9 } } else { peer() };
        let received = s.receive(f::RMTFS_PORT, p, &b);
        if received.is_ok() {
            assert!(s.poll(&mut r).is_err())
        }
        assert!(r.ops.is_empty());
        assert!(!s.drained());
    }
}
#[test]
fn queued_requests_wait_for_actual_send_and_foreign_receipts_poison() {
    let mut s = service();
    let mut r = Ram::new();
    for (tx, p) in [(1, Path::Fs1), (2, Path::Fs2)] {
        s.receive(f::RMTFS_PORT, peer(), &open(tx, p)).unwrap()
    }
    let a = s.poll(&mut r).unwrap().unwrap();
    assert!(s.poll(&mut r).unwrap().is_none());
    s.sent(a.ticket).unwrap();
    assert!(!s.drained());
    let b = s.poll(&mut r).unwrap().unwrap();
    assert_ne!(a.ticket, b.ticket);
    assert!(s.sent(a.ticket).is_err());
    assert!(!s.drained());
    assert!(s.poll(&mut r).is_err());
}
#[test]
fn replay_restores_retained_read_and_retired_caller_refuses() {
    let mut s = service();
    let mut r = Ram::new();
    let c = caller(&mut s, &mut r);
    let b = io(2, c, false, 0x90001000);
    let first = execute(&mut s, &mut r, &b);
    r.data[..512].fill(7);
    assert_eq!(execute(&mut s, &mut r, &b), first);
    assert_eq!(&r.data[..512], &[1; 512]);
    execute(&mut s, &mut r, &req(3, 2, &[(1, &c.to_le_bytes())]));
    let before = r.ops.len();
    s.receive(f::RMTFS_PORT, peer(), &io(4, c, true, 0x90001000)).unwrap();
    assert!(s.poll(&mut r).is_err());
    assert_eq!(r.ops.len(), before);
}
#[test]
fn payload_or_final_owner_failure_never_exposes_reply() {
    for end_fail in [false, true] {
        let mut s = service();
        let mut r = Ram::new();
        let c = caller(&mut s, &mut r);
        r.fail = 1;
        r.end_fail = end_fail;
        if end_fail {
            r.fail = usize::MAX
        }
        s.receive(f::RMTFS_PORT, peer(), &io(2, c, false, 0x90001000)).unwrap();
        assert!(s.poll(&mut r).is_err());
        assert!(!s.drained());
        assert!(s.poll(&mut r).is_err());
    }
}
#[test]
fn rfsa_replay_bounded_and_changed_size_rejected() {
    let mut s = service();
    let mut r = Ram::new();
    let p = Address { node: 0, port: 10 };
    let b = req(1, 0x23, &[(1, &1u32.to_le_bytes()), (2, &512u32.to_le_bytes())]);
    for _ in 0..4 {
        s.receive(f::RFSA_PORT, p, &b).unwrap();
        let q = s.poll(&mut r).unwrap().unwrap();
        s.sent(q.ticket).unwrap()
    }
    s.receive(f::RFSA_PORT, p, &b).unwrap();
    assert!(s.poll(&mut r).is_err());
    assert!(r.ops.is_empty());
    assert!(!s.drained());
}
#[test]
fn unknown_alias_truthfully_unavailable_and_queue_bounded() {
    let mut s = service();
    let mut r = Ram::new();
    let b = execute(&mut s, &mut r, &req(1, 1, &[(1, b"/boot/modem_fsg_oem_1")]));
    assert_eq!(Message::parse(&b).unwrap().required(2).unwrap(), [1, 0, 1, 0]);
    for tx in 2..10 {
        s.receive(f::RMTFS_PORT, peer(), &open(tx, Path::Fs1)).unwrap()
    }
    assert!(s.receive(f::RMTFS_PORT, peer(), &open(10, Path::Fs1)).is_err());
    assert!(s.poll(&mut r).is_err());
    assert!(r.ops.is_empty());
}

#[test]fn rejected_request_and_expected_peer_are_distinct_cached_metadata(){
 let mut s=service();let mut r=Ram::new();let _=caller(&mut s,&mut r);let request=open(2,Path::Fs2);let other=Address{node:1,port:25};assert_eq!(s.receive(f::RMTFS_PORT,other,&request),Err(Error::Correlation));let d=s.diagnostic();assert!(d.failed);assert_eq!(d.stage,"receive/node-port");assert_eq!(d.expected_rmtfs,Some(peer()));let actual=d.request.unwrap();assert_eq!(actual.peer,other);assert_eq!(actual.local,68);assert_eq!(actual.header,Some((0,2,1,(request.len()-7)as u16)));assert!(r.ops.is_empty());
}
#[test]fn model_failure_keeps_its_own_request_metadata(){
 let mut s=service();let mut r=Ram::new();let id=caller(&mut s,&mut r);let bytes=io(2,id+1,true,0x90001000);s.receive(f::RMTFS_PORT,peer(),&bytes).unwrap();assert!(s.poll(&mut r).is_err());let d=s.diagnostic();assert!(d.failed);assert_eq!(d.stage,"poll/model-validation");assert_eq!(d.iovec,Some(((0,0x90001000,1),1,true)));assert_eq!(d.request.unwrap().header,Some((0,2,3,(bytes.len()-7)as u16)));assert!(r.ops.is_empty());
}

/// The modem's second OPEN came from port 10 with its own transaction 1
/// (results/oneplus-6/port-20261111/rfsa-files-2); its reply goes back to port 10.
#[test]
fn second_modem_port_opens_and_is_answered_on_its_own_port() {
    let mut s = service();
    let mut r = Ram::new();
    let fs1 = caller(&mut s, &mut r);
    let other = Address { node: 0, port: 10 };
    s.receive(f::RMTFS_PORT, other, &open(1, Path::Fs2)).unwrap();
    let p = s.poll(&mut r).unwrap().unwrap();
    assert_eq!(p.peer, other);
    let fs2 = u32::from_le_bytes(Message::parse(&p.bytes).unwrap().required(16).unwrap().try_into().unwrap());
    assert_ne!(fs2, fs1);
    s.sent(p.ticket).unwrap();
    assert!(s.drained());
}
/// The OnePlus 6T modem's first RW_IOVEC (results/oneplus-6t/port-20261112/console-8.log): one entry, sector 2,
/// region-relative address 0x400, 0xffe sectors, a read that ends exactly at the 2 MiB modemst1 image and buffer.
/// The model and geometry admit it, and it moves the whole range through the shared memory in 64 KiB pieces.
#[test]
fn the_6t_modem_first_read_of_modemst1_is_admitted_end_to_end() {
    let mut s = Service::new(
        Geometry::new(0x90001000).unwrap(),
        Images::new(core::array::from_fn(|i| (0..2 << 20).map(|b| (b / 512 + i) as u8).collect())).unwrap(),
    )
    .unwrap();
    s.bind(0).unwrap();
    let mut r = Ram::new();
    let c = caller(&mut s, &mut r);
    let mut entry = vec![1];
    for n in [2u32, 0x400, 0xffe] {
        entry.extend(n.to_le_bytes())
    }
    let b = req(2, 3, &[(1, &c.to_le_bytes()), (2, &[0]), (3, &entry), (4, &[1])]);
    let reply = execute(&mut s, &mut r, &b);
    let m = Message::parse(&reply).unwrap();
    assert_eq!(m.required(2).unwrap()[..4], [0, 0, 0, 0], "a success result");
    for sector in [2usize, 3, 0x7ff, 0xfff] {
        assert!(r.data[sector * 512..(sector + 1) * 512].iter().all(|&b| b == sector as u8), "sector {sector:#x}");
    }
    let writes: Vec<_> = r.ops.iter().filter(|o| o.0).collect();
    assert_eq!(writes.len(), 32);
    assert_eq!(*writes.last().unwrap(), &(true, 0x1f0400, 0xfc00));
}
