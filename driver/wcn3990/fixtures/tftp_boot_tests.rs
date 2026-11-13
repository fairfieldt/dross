use super::*;
use alloc::{vec, vec::Vec};
use core::sync::atomic::{AtomicUsize, Ordering::*};
use discovery::Edge;
use discovery::firmware::FirmwareDiscovery;
use std::{collections::VecDeque, sync::Arc};
use wlan_asset::{ImmutableSource, Verified};
struct Input {
    bytes: Vec<u8>,
    reads: Arc<AtomicUsize>,
}
unsafe impl ImmutableSource for Input {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read(&self, o: u64, b: &mut [u8]) -> Result<()> {
        self.reads.fetch_add(1, AcqRel);
        let o = o as usize;
        b.copy_from_slice(self.bytes.get(o..o + b.len()).ok_or(Error::Range)?);
        Ok(())
    }
}
fn boot() -> (FirmwareDiscovery<Input>, Arc<AtomicUsize>, Vec<u8>) {
    let bytes = std::fs::read(std::env::var("OEM_WLANMDSP").unwrap()).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let asset = Verified::verify(Input { bytes: bytes.clone(), reads: reads.clone() }).unwrap();
    (FirmwareDiscovery::new(asset).unwrap(), reads, bytes)
}
fn cmd(c: u16, ch: u16, v: u32) -> Vec<u8> {
    glink::Header { command: c, channel: ch, value: v }.encode()
}
fn packet(kind: u32, src: u32, dst: u32, body: &[u8]) -> Vec<u8> {
    qrtr::Packet {
        kind,
        source: qrtr::Address { node: 0, port: src },
        destination: qrtr::Address { node: 1, port: dst },
        confirm_rx: false,
        body,
    }
    .encode()
    .unwrap()
}
fn control(kind: u32, service: u32, instance: u32) -> Vec<u8> {
    let mut b = Vec::new();
    for w in [kind, service, instance, 0, 42] {
        b.extend(w.to_le_bytes())
    }
    let mut p = packet(kind, qrtr::CONTROL_PORT, qrtr::CONTROL_PORT, &b);
    for at in [12, 28] {
        p[at..at + 4].copy_from_slice(&0xffffu32.to_le_bytes())
    }
    p
}
struct Pipe {
    rx: VecDeque<u8>,
    tx: Vec<Vec<u8>>,
    intents: VecDeque<(u32, usize)>,
    pending: VecDeque<Vec<u8>>,
    waiting: bool,
    hello: bool,
    advertised: bool,
    locator_advertised: bool,
    locator_answered: bool,
    policy_first: bool,
    policy_answered: bool,
    locator_fault: bool,
    locator_ad_fault: bool,
    rmtfs_open: bool,
    rmtfs_advertised: bool,
    rmtfs_answered: bool,
    rmtfs_ad_fault: bool,
    rmtfs_reply_fault: bool,
    rmtfs_bad_peer: bool,
    rmtfs_bad_destination: bool,
    block_rmtfs_ad: bool,
    block_rmtfs_reply: bool,
    rmtfs_blocked: usize,
    server_check: bool,
    full: bool,
    bad_peer: bool,
    uncertain: bool,
    restart: bool,
    bad_port: bool,
    data_fault: bool,
    announce: bool,
    remaining: usize,
    ports: Vec<u32>,
    data: Vec<u8>,
    transfer_port: u32,
    block: usize,
    window: usize,
    notified: usize,
}
impl Pipe {
    fn new(full: bool) -> Self {
        let mut p = Self {
            rx: VecDeque::new(),
            tx: Vec::new(),
            intents: VecDeque::new(),
            pending: VecDeque::new(),
            waiting: false,
            hello: false,
            advertised: false,
            locator_advertised: false,
            locator_answered: false,
            policy_first: false,
            policy_answered: false,
            locator_fault: false,
            locator_ad_fault: false,
            rmtfs_open: false,
            rmtfs_advertised: false,
            rmtfs_answered: false,
            rmtfs_ad_fault: false,
            rmtfs_reply_fault: false,
            rmtfs_bad_peer: false,
            rmtfs_bad_destination: false,
            block_rmtfs_ad: false,
            block_rmtfs_reply: false,
            rmtfs_blocked: 0,
            server_check: false,
            full,
            bad_peer: false,
            uncertain: false,
            restart: false,
            bad_port: false,
            data_fault: false,
            announce: true,
            remaining: 1,
            ports: Vec::new(),
            data: Vec::new(),
            transfer_port: 0,
            block: 7680,
            window: 10,
            notified: 0,
        };
        p.inject(cmd(0, 1, 4));
        p.inject(cmd(1, 1, 0));
        let mut o = cmd(2, 7, 7);
        o.extend(b"IPCRTR\0");
        o.resize(16, 0);
        p.inject(o);
        p.inject(cmd(4, 1, 0));
        let mut i = cmd(5, 7, 1);
        i.extend(8192u32.to_le_bytes());
        i.extend(55u32.to_le_bytes());
        p.inject(i);
        p
    }
    fn inject(&mut self, b: Vec<u8>) {
        self.rx.extend(b)
    }
    fn peer(&mut self, b: Vec<u8>) {
        self.pending.push_back(b);
        self.feed()
    }
    fn request(&self) -> Vec<u8> {
        if self.server_check { return packet(1,99,2,b"\0\x02/readwrite/server_check.txt\0octet\0tsize\x001\0"); }
        let mut body = vec![0, 1];
        body.extend(tftp::FIRMWARE_PATH);
        body.extend(b"\0octet\0blksize\x007680\0tsize\x000\0wsize\x0010\0");
        if !self.full {
            body.extend(b"rsize\x0052\0");
        }
        let mut request = packet(1, 99, 2, &body);
        if self.bad_peer {
            request[8..12].copy_from_slice(&3u32.to_le_bytes())
        }
        request
    }
    fn feed(&mut self) {
        while let Some(packet) = self.pending.front() {
            let Some(pos) = self.intents.iter().position(|(_, n)| *n >= packet.len()) else {
                if !self.waiting {
                    self.inject(cmd(7, 7, 1024));
                    self.waiting = true
                }
                break;
            };
            let (id, _) = self.intents.remove(pos).unwrap();
            let packet = self.pending.pop_front().unwrap();
            let mut b = cmd(9, 7, id);
            b.extend((packet.len() as u32).to_le_bytes());
            b.extend(0u32.to_le_bytes());
            b.extend(packet);
            b.resize((b.len() + 7) & !7, 0);
            self.inject(b)
        }
    }
    fn receive(&mut self, bytes: &[u8]) -> Result<()> {
        let h = glink::Header::parse(bytes)?;
        if h.command == 5 {
            for entry in bytes[8..].chunks_exact(8) {
                let n = u32::from_le_bytes(entry[..4].try_into().unwrap());
                let id = u32::from_le_bytes(entry[4..].try_into().unwrap());
                self.intents.push_back((id, n as usize));
            }
            self.waiting = false;
            self.feed();
        }
        if h.command == 9 {
            self.inject(cmd(14, 7, h.value));
            let n = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
            assert_eq!(&bytes[12..16], &[0, 0, 0, 0]);
            let raw = &bytes[16..16 + n];
            let p = qrtr::Packet::parse(raw)?;
            if p.kind == 2 && !self.hello {
                self.hello = true;
                self.peer(control(2, 0, 0));
            }
            if p.kind == 4 {
                assert_eq!(&raw[12..16], &0xffffu32.to_le_bytes());
                let words: Vec<_> = p.body.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
                if words[1] == 14 {
                    assert_eq!(words, vec![4,14,1,1,68]);
                    if self.rmtfs_ad_fault { return Err(Error::Uncertain); }
                    self.rmtfs_advertised = true;
                    if self.rmtfs_open {
                        let mut query=qmi::Builder::new(qmi::Kind::Request,0x55,1);
                        query.field(1,b"/boot/modem_fs1")?;
                        let mut request=packet(1,77,68,&query.finish());
                        if self.rmtfs_bad_peer { request[8..12].copy_from_slice(&3u32.to_le_bytes()); }
                        if self.rmtfs_bad_destination { request[28..32].copy_from_slice(&69u32.to_le_bytes()); }
                        self.peer(request);
                    }
                    return Ok(());
                }
                if words[1] == 64 {
                    assert_eq!(words, vec![4, 64, 257, 1, 67]);
                    if self.locator_ad_fault { return Err(Error::Uncertain); }
                    self.locator_advertised = true;
                    let (txn, name, port): (u16, &[u8], u32) = if self.policy_first { (1, b"tms/pddump_disabled", 8) } else { (0x1234, b"kernel/elf_loader", 88) };
                    let mut query = qmi::Builder::new(qmi::Kind::Request, txn, 0x21);
                    query.field(1, name)?;
                    self.peer(packet(1, port, 67, &query.finish()));
                    return Ok(());
                }
                assert_eq!(words, vec![4, 4096, 1, 1, 2]);
                if let Ok(path)=std::env::var("TFTP_C_VECTORS"){
                    let text=std::fs::read_to_string(path).unwrap();let hex=text.lines().find_map(|s|s.strip_prefix("advertisement ")).unwrap();let body:Vec<_>=(0..hex.len()).step_by(2).map(|i|u8::from_str_radix(&hex[i..i+2],16).unwrap()).collect();assert_eq!(p.body,body);
                }

                self.advertised = true;
                if self.uncertain {
                    return Err(Error::Uncertain);
                }
                if self.restart {
                    self.peer(control(3, 0, 0));
                    return Ok(());
                }
                // The real OEM loader waits on locator metadata before RFS.
            }
            if p.kind == 1 {
                if p.source.port == 68 {
                    assert!(self.rmtfs_advertised);
                    assert_eq!(p.destination,qrtr::Address{node:0,port:77});
                    let mut query=qmi::Builder::new(qmi::Kind::Request,0x55,1);
                    query.field(1,b"/boot/modem_fs1")?;
                    assert_eq!(p.body,rmtfs_negative::unavailable(&query.finish())?);
                    assert_eq!(qmi::Message::parse(p.body)?.status(),Err(Error::Remote{result:1,error:1}));
                    if self.rmtfs_reply_fault { return Err(Error::Uncertain); }
                    self.rmtfs_answered = true;
                    return Ok(());
                }
                if p.source.port == 67 {
                    assert!(self.locator_advertised);
                    if self.policy_first && !self.policy_answered {
                        assert_eq!(p.destination, qrtr::Address {node:0, port:8});
                        let mut query = qmi::Builder::new(qmi::Kind::Request, 1, 0x21);
                        query.field(1, b"tms/pddump_disabled")?;
                        assert_eq!(p.body, servreg::domain_list(&query.finish())?);
                        let response = qmi::Message::parse(p.body)?;
                        response.status()?;
                        assert_eq!(response.required(16)?, &[0,0]);
                        self.policy_answered = true;
                        let mut next = qmi::Builder::new(qmi::Kind::Request, 0x1234, 0x21);
                        next.field(1, b"kernel/elf_loader")?;
                        self.peer(packet(1, 88, 67, &next.finish()));
                        return Ok(());
                    }
                    assert_eq!(p.destination, qrtr::Address {node:0, port:88});
                    let mut query = qmi::Builder::new(qmi::Kind::Request, 0x1234, 0x21);
                    query.field(1, b"kernel/elf_loader")?;
                    assert_eq!(p.body, servreg::domain_list(&query.finish())?);
                    if self.locator_fault { return Err(Error::Uncertain); }
                    self.locator_answered = true;
                    self.peer(self.request());
                    return Ok(());
                }
                assert!(self.locator_answered);
                self.transfer_port = p.source.port;
                if self.ports.last() != Some(&self.transfer_port) {
                    self.ports.push(self.transfer_port)
                }
                assert!((3..67).contains(&self.transfer_port));
                let body = p.body;
                if body[..2] == [0, 5] {
                    assert!(self.server_check);
                    assert_eq!(&body[2..4], &[0,2]);
                } else if body[..2] == [0, 6] {
                    self.peer(packet(1, if self.bad_port { 100 } else { 99 }, self.transfer_port, &[0, 4, 0, 0]));
                } else if body[..2] == [0, 3] {
                    let block = u16::from_be_bytes([body[2], body[3]]) as usize;
                    assert_eq!(block, (self.data.len() / self.block) + 1);
                    self.data.extend(&body[4..]);
                    if self.data_fault {
                        return Err(Error::Uncertain);
                    }
                    let last = body.len() - 4 < self.block;
                    if block % self.window == 0 || last {
                        let b = (block as u16).to_be_bytes();
                        self.peer(packet(1, 99, self.transfer_port, &[0, 4, b[0], b[1]]));
                    }
                    if last {
                        if self.remaining > 1 {
                            self.remaining -= 1;
                            self.peer(self.request())
                        } else if self.announce {
                            self.peer(control(4, 0x45, 1));
                        }
                    }
                } else {
                    panic!("Unexpected firmware response")
                }
            }
        }
        Ok(())
    }
}
impl Edge for Pipe {
    fn write(&mut self, b: &[u8]) -> Result<()> {
        let h=glink::Header::parse(b)?;
        if h.command==9 && b.len()>=16 {
            let n=u32::from_le_bytes(b[8..12].try_into().unwrap())as usize;
            if let Ok(p)=qrtr::Packet::parse(&b[16..16+n]) {
                let ad=p.kind==4&&p.body.get(4..8)==Some(&14u32.to_le_bytes());
                if (self.block_rmtfs_ad&&ad)||(self.block_rmtfs_reply&&p.kind==1&&p.source.port==68) {
                    self.rmtfs_blocked+=1;return Err(Error::Busy);
                }
            }
        }
        self.tx.push(b.to_vec());
        self.receive(b)
    }
    fn read_notification(&mut self) -> Result<()> {
        self.notified += 1;
        if self.block_rmtfs_ad || self.block_rmtfs_reply { Err(Error::Busy) } else { Ok(()) }
    }
    fn available(&mut self) -> Result<usize> {
        Ok(self.rx.len())
    }
    fn peek(&mut self, o: usize, n: usize) -> Result<Vec<u8>> {
        if o + n > self.rx.len() {
            return Err(Error::Length);
        }
        Ok(self.rx.iter().skip(o).take(n).copied().collect())
    }
    fn consume(&mut self, n: usize) -> Result<()> {
        if n > self.rx.len() {
            return Err(Error::Length);
        }
        self.rx.drain(..n);
        Ok(())
    }
    fn kick(&mut self) -> Result<()> {
        Ok(())
    }
}
fn run(b: &mut FirmwareDiscovery<Input>, p: &mut Pipe) -> Result<Option<qrtr::Server>> {
    b.begin()?;
    for _ in 0..20000 {
        if let Some(s) = b.poll(p)? {
            return Ok(Some(s));
        }
    }
    Ok(None)
}
#[test]
fn actual_oem_full_transfer_then_real_advertisement_is_required() {
    let (mut b, _, bytes) = boot();
    let mut p = Pipe::new(true);
    let s = run(&mut b, &mut p).unwrap().unwrap();
    assert_eq!(s.service, 0x45);
    assert_eq!(p.data, bytes);
    let o = b.firmware_observed();
    assert!(o.advertised && o.locator_advertised);
    assert_eq!((o.locator_requests, o.locator_sent), (1, 1));
    assert_eq!((o.requests, o.finished, o.sent_bytes), (1, 1, 3035876));
}
#[test]
fn partial_file_request_only_reads_that_logical_extent() {
    let (mut b, _, bytes) = boot();
    let mut p = Pipe::new(false);
    run(&mut b, &mut p).unwrap().unwrap();
    assert_eq!(p.data, &bytes[..52]);
    assert_eq!(b.firmware_observed().sent_bytes, 52);
}
#[test]
fn wrong_peer_cannot_read_or_complete() {
    let (mut b, reads, _) = boot();
    let hashed = reads.load(Acquire);
    let mut p = Pipe::new(false);
    p.bad_peer = true;
    assert!(run(&mut b, &mut p).is_err());
    assert_eq!(reads.load(Acquire), hashed);
    assert!(p.data.is_empty());
    assert_eq!(b.server(), None);
}
#[test]
fn unknown_advertisement_publication_and_remote_restart_never_replay() {
    for restart in [false, true] {
        let (mut b, _, _) = boot();
        let mut p = Pipe::new(false);
        p.uncertain = !restart;
        p.restart = restart;
        assert!(run(&mut b, &mut p).is_err());
        let n = p.tx.len();
        assert_eq!(b.poll(&mut p), Err(Error::Uncertain));
        assert_eq!(p.tx.len(), n);
        assert_eq!(b.server(), None);
        assert!(p.data.is_empty());
    }
}

#[test]
fn data_receipt_failure_and_wrong_transfer_peer_never_publish_ready() {
    for data in [false, true] {
        let (mut b, reads, _) = boot();
        let hashed = reads.load(Acquire);
        let mut p = Pipe::new(false);
        p.data_fault = data;
        p.bad_port = !data;
        assert!(run(&mut b, &mut p).is_err());
        let n = p.tx.len();
        assert_eq!(b.poll(&mut p), Err(Error::Uncertain));
        assert_eq!(p.tx.len(), n);
        assert_eq!(b.server(), None);
        assert_eq!(b.firmware_observed().sent_bytes, 0);
        if !data {
            assert_eq!(reads.load(Acquire), hashed)
        }
    }
}
#[test]
fn completed_transfers_never_reuse_private_ports() {
    let (mut b, _, bytes) = boot();
    let mut p = Pipe::new(false);
    p.remaining = 2;
    run(&mut b, &mut p).unwrap().unwrap();
    assert_eq!(p.ports, vec![3, 4]);
    assert_eq!(p.data, [&bytes[..52], &bytes[..52]].concat());
    assert_eq!(b.firmware_observed().finished, 2);
}
#[test]
fn completed_file_without_service_advertisement_does_not_make_ready() {
    let (mut b, _, bytes) = boot();
    let mut p = Pipe::new(false);
    p.announce = false;
    assert_eq!(run(&mut b, &mut p).unwrap(), None);
    assert_eq!(p.data, &bytes[..52]);
    assert_eq!(b.firmware_observed().finished, 1);
    assert_eq!(b.server(), None);
}

#[test]
fn partial_locator_publication_never_replays_or_makes_ready() {
    let (mut b, reads, _) = boot(); let hashed=reads.load(Acquire);
    let mut p=Pipe::new(false); p.locator_fault=true;
    assert!(run(&mut b,&mut p).is_err());
    assert_eq!(b.firmware_observed().locator_sent,0);
    let before=p.tx.len(); assert_eq!(b.poll(&mut p),Err(Error::Uncertain));
    assert_eq!(p.tx.len(),before); assert_eq!(b.server(),None);
    assert_eq!(reads.load(Acquire),hashed); assert!(p.data.is_empty());
}

#[test]
fn locator_advertisement_requires_an_actual_successful_publication_receipt() {
    let (mut b, reads, _) = boot(); let hashed=reads.load(Acquire);
    let mut p=Pipe::new(false); p.locator_ad_fault=true;
    assert!(run(&mut b,&mut p).is_err()); let o=b.firmware_observed();
    assert!(!o.locator_advertised); assert_eq!(o.locator_requests,0);
    let before=p.tx.len(); assert_eq!(b.poll(&mut p),Err(Error::Uncertain));
    assert_eq!(p.tx.len(),before); assert_eq!(b.server(),None); assert_eq!(reads.load(Acquire),hashed);
}
#[test]
fn actual_fixed_wrq_is_observed_and_still_refused_without_asset_reads() {
    let (mut b, reads, _) = boot(); let hashed=reads.load(Acquire);
    let mut p=Pipe::new(false); p.server_check=true;
    assert_eq!(run(&mut b,&mut p).unwrap(),None); let o=b.firmware_observed();
    let request=o.last_request.unwrap();
    assert_eq!((request.opcode,request.path,request.tsize),(2,rfs_request::Path::ServerCheck,Some(1)));
    assert_eq!((o.requests,o.rejected,o.sent_bytes,o.finished),(1,1,0,0));
    assert_eq!(b.server(),None); assert_eq!(reads.load(Acquire),hashed); assert!(p.data.is_empty());
}

#[test]
fn empty_policy_reply_does_not_block_next_query_or_wrq_without_interrupt_delivery() {
    let (mut b, reads, _) = boot(); let hashed = reads.load(Acquire);
    let mut p = Pipe::new(false); p.policy_first = true; p.server_check = true;
    // Pipe has no IRQ/Notification delivery mechanism: queued FIFO bytes alone
    // drive both correlated replies and the subsequent (still refused) WRQ.
    assert_eq!(run(&mut b, &mut p).unwrap(), None);
    assert!(p.policy_answered && p.locator_answered);
    assert_eq!(p.notified, 0);
    let o = b.firmware_observed();
    assert_eq!((o.locator_requests, o.locator_sent), (2, 2));
    assert_eq!((o.requests, o.rejected, o.sent_bytes, o.finished), (1, 1, 0, 0));
    assert_eq!(o.last_request.unwrap().path, rfs_request::Path::ServerCheck);
    assert_eq!(reads.load(Acquire), hashed); assert_eq!(b.server(), None);
}

#[test]
fn fixed_negative_rmtfs_open_is_real_failure_and_does_not_read_asset_or_make_ready() {
    let (mut b,reads,_) = boot();let hashed=reads.load(Acquire);
    let mut p=Pipe::new(false);p.rmtfs_open=true;p.server_check=true;
    assert_eq!(run(&mut b,&mut p).unwrap(),None);
    let o=b.firmware_observed();assert!(p.rmtfs_answered&&o.rmtfs_advertised);
    assert_eq!((o.rmtfs_requests,o.rmtfs_sent),(1,1));
    let q=o.rmtfs_query.unwrap();assert_eq!(q.path,rmtfs_negative::Path::Fs1);
    assert!(q.sent);assert_eq!(q.transaction,0x55);assert_eq!(q.unknown_hash,0);
    assert_eq!(reads.load(Acquire),hashed);assert_eq!(b.server(),None);assert!(p.data.is_empty());
}
#[test]
fn negative_rmtfs_cannot_bypass_actual_firmware_transfer_and_service_advertisement() {
    let(mut b,_,bytes)=boot();let mut p=Pipe::new(true);p.rmtfs_open=true;
    assert_eq!(run(&mut b,&mut p).unwrap().unwrap().service,0x45);
    assert!(p.rmtfs_answered);assert_eq!(p.data,bytes);assert_eq!(b.firmware_observed().finished,1);
}
#[test]
fn rmtfs_advertisement_reply_and_wrong_peer_failures_quarantine_without_ready() {
    for mode in 0..4 {
        let(mut b,reads,_)=boot();let hashed=reads.load(Acquire);let mut p=Pipe::new(false);
        p.rmtfs_open=true;p.rmtfs_ad_fault=mode==0;p.rmtfs_reply_fault=mode==1;p.rmtfs_bad_peer=mode==2;p.rmtfs_bad_destination=mode==3;
        assert!(run(&mut b,&mut p).is_err());let o=b.firmware_observed();
        if mode==0 {assert!(!o.rmtfs_advertised);}
        assert_eq!(o.rmtfs_sent,0);assert_eq!(b.server(),None);
        let before=p.tx.len();assert_eq!(b.poll(&mut p),Err(Error::Uncertain));assert_eq!(p.tx.len(),before);
        assert_eq!(reads.load(Acquire),hashed);assert!(p.data.is_empty());
    }
}

#[test]
fn known_busy_advertisement_cannot_mark_published_or_complete_early_service() {
    let(mut b,_,_)=boot();let mut p=Pipe::new(false);p.block_rmtfs_ad=true;b.begin().unwrap();
    for _ in 0..300{assert_eq!(b.poll(&mut p).unwrap(),None);if p.rmtfs_blocked>0{break;}}
    assert!(p.rmtfs_blocked>0);assert!(!b.firmware_observed().rmtfs_advertised);
    p.peer(control(4,0x45,1));
    for _ in 0..100{assert_eq!(b.poll(&mut p).unwrap(),None);}
    assert!(!b.firmware_observed().rmtfs_advertised);assert_eq!(b.state(),discovery::State::Looking);
    p.block_rmtfs_ad=false;let mut ready=false;
    for _ in 0..2000{if b.poll(&mut p).unwrap().is_some(){ready=true;break;}}
    assert!(ready);assert!(b.firmware_observed().rmtfs_advertised);
}
#[test]
fn known_busy_open_reply_has_no_sent_receipt_and_retains_before_ready() {
    let(mut b,_,_)=boot();let mut p=Pipe::new(false);p.rmtfs_open=true;p.block_rmtfs_reply=true;p.server_check=true;b.begin().unwrap();
    for _ in 0..300{assert_eq!(b.poll(&mut p).unwrap(),None);if p.rmtfs_blocked>0{break;}}
    assert!(p.rmtfs_blocked>0);let o=b.firmware_observed();assert!(o.rmtfs_advertised);assert_eq!((o.rmtfs_requests,o.rmtfs_sent),(1,0));assert!(!o.rmtfs_query.unwrap().sent);
    p.peer(control(4,0x45,1));for _ in 0..100{assert_eq!(b.poll(&mut p).unwrap(),None);}
    assert_eq!(b.firmware_observed().rmtfs_sent,0);assert_eq!(b.state(),discovery::State::Looking);
    p.block_rmtfs_reply=false;let mut ready=false;
    for _ in 0..2000{if b.poll(&mut p).unwrap().is_some(){ready=true;break;}}
    assert!(ready);let o=b.firmware_observed();assert_eq!(o.rmtfs_sent,1);assert!(o.rmtfs_query.unwrap().sent);
}
