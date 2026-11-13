use crate::{
    Error,
    qmi::{Builder, Kind, Message},
    qrtr::{self, Address, Packet, Server},
    session::{Session, State},
    wlfw::{self, MsaRange, Request},
};
use alloc::{vec, vec::Vec};
const LOCAL: Address = Address { node: 1, port: 0x4000 };
const REMOTE: Address = Address { node: 3, port: 0x123 };
fn session() -> Session {
    Session::new(LOCAL, Server { service: 0x45, instance: 1, address: REMOTE }).unwrap()
}
fn packet(body: &[u8]) -> Vec<u8> {
    Packet { kind: 1, source: REMOTE, destination: LOCAL, confirm_rx: false, body }.encode().unwrap()
}
fn response(transaction: u16, id: u16) -> Vec<u8> {
    let mut b = Builder::new(Kind::Response, transaction, id);
    b.field(2, &[0, 0, 0, 0]).unwrap();
    packet(&b.finish())
}
#[test]
fn qrtr_padding_lengths_and_legacy_control_port() {
    let bytes = packet(b"abc");
    assert_eq!(bytes.len(), 36);
    assert_eq!(Packet::parse(&bytes).unwrap().body, b"abc");
    for n in 0..bytes.len() {
        assert!(Packet::parse(&bytes[..n]).is_err());
    }
    let mut control = qrtr::lookup(LOCAL, 3).unwrap();
    control[28..32].copy_from_slice(&0xffffu32.to_le_bytes());
    assert_eq!(Packet::parse(&control).unwrap().destination.port, qrtr::CONTROL_PORT);
    let mut extra = bytes;
    extra.extend_from_slice(&[0; 4]);
    assert_eq!(Packet::parse(&extra), Err(Error::Length));
}
#[test]
fn qrtr_discovery_filters_service_version() {
    let mut body = vec![];
    for x in [4u32, 0x45, 0x101, 3, 0x123] {
        body.extend_from_slice(&x.to_le_bytes());
    }
    let p = Packet {
        kind: 4,
        source: Address { node: 3, port: qrtr::CONTROL_PORT },
        destination: Address { node: 1, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    };
    let bytes = p.encode().unwrap();
    let server = Server::announcement(Packet::parse(&bytes).unwrap()).unwrap();
    assert!(server.is_wlfw());
    assert_eq!(server.address, REMOTE);
    assert!(!Server { instance: 2, ..server }.is_wlfw());
    let lookup = qrtr::lookup(LOCAL, 3).unwrap();
    assert_eq!(&Packet::parse(&lookup).unwrap().body[8..12], &[0; 4]);
    let resume = qrtr::resume(LOCAL, REMOTE).unwrap();
    let p = Packet::parse(&resume).unwrap();
    assert_eq!(p.kind, 7);
    assert_eq!(&p.body[4..12], &[1, 0, 0, 0, 0, 0x40, 0, 0]);
}
#[test]
fn qmi_rejects_truncated_duplicate_and_overlength_fields() {
    let mut b = Builder::new(Kind::Response, 1, 0x24);
    b.field(2, &[0; 4]).unwrap();
    assert_eq!(b.field(2, &[0]), Err(Error::Duplicate));
    let mut raw = b.finish();
    raw.extend_from_slice(&[2, 0, 0]);
    raw[5..7].copy_from_slice(&10u16.to_le_bytes());
    assert_eq!(Message::parse(&raw), Err(Error::Duplicate));
    raw[7..10].copy_from_slice(&[2, 255, 255]);
    assert_eq!(Message::parse(&raw), Err(Error::Length));
}
#[test]
fn source_bound_and_transaction_must_all_match() {
    let mut s = session();
    let request = s.prepare(Request::Capabilities, 0, 10).unwrap();
    let sent = Message::parse(Packet::parse(&request).unwrap().body).unwrap();
    assert_eq!(sent.transaction, 1);
    s.publish().unwrap();
    assert!(s.accept(&response(2, 0x24)).is_err());
    assert!(s.accept(&response(1, 0x20)).is_err());
    let mut wrong = response(1, 0x24);
    wrong[8..12].copy_from_slice(&9u32.to_le_bytes());
    assert!(s.accept(&wrong).is_err());
    assert_eq!(s.state(), State::Published);
    s.accept(&response(1, 0x24)).unwrap();
    assert_eq!(s.state(), State::Idle);
}
#[test]
fn timeout_retains_request_and_late_matching_response_can_settle_it() {
    let mut s = session();
    s.prepare(Request::Capabilities, 10, 20).unwrap();
    s.publish().unwrap();
    assert!(!s.expire(19));
    assert!(s.expire(20));
    assert_eq!(s.state(), State::Uncertain);
    assert_eq!(s.prepare(Request::Capabilities, 20, 30), Err(Error::Uncertain));
    assert_eq!(s.cancel_prepared(), Err(Error::Uncertain));
    s.accept(&response(1, 0x24)).unwrap();
    assert_eq!(s.state(), State::Idle);
}
#[test]
fn unpublished_cancel_does_not_reuse_transaction() {
    let mut s = session();
    s.prepare(Request::Capabilities, 0, 10).unwrap();
    s.cancel_prepared().unwrap();
    let bytes = s.prepare(Request::Capabilities, 0, 10).unwrap();
    assert_eq!(Message::parse(Packet::parse(&bytes).unwrap().body).unwrap().transaction, 2);
}
#[test]
fn malformed_matching_response_never_retires_pending() {
    let mut s = session();
    s.prepare(Request::Capabilities, 0, 10).unwrap();
    s.publish().unwrap();
    let mut b = Builder::new(Kind::Response, 1, 0x24);
    b.field(2, &[0]).unwrap();
    assert!(s.accept(&packet(&b.finish())).is_err());
    assert_eq!(s.state(), State::Uncertain);
}
#[test]
fn indication_does_not_complete_request() {
    let mut s = session();
    s.prepare(Request::Capabilities, 0, 10).unwrap();
    s.publish().unwrap();
    let b = Builder::new(Kind::Indication, 0, 0x21).finish();
    assert_eq!(s.accept(&packet(&b)).unwrap().kind, Kind::Indication);
    assert_eq!(s.state(), State::Published);
}
#[test]
fn transaction_wrap_requires_new_transport_epoch() {
    let mut s = session();
    for _ in 1..=u16::MAX {
        s.prepare(Request::Capabilities, 0, 1).unwrap();
        s.cancel_prepared().unwrap();
    }
    assert_eq!(s.prepare(Request::Capabilities, 0, 1), Err(Error::Range));
    assert_eq!(s.state(), State::Exhausted);
}
#[test]
fn board_segmentation_bounds() {
    assert!(Request::BoardChunk { board: &[], segment: 0 }.encode(1).is_err());
    assert!(Request::BoardChunk { board: &[1], segment: 1 }.encode(1).is_err());
    assert!(Request::BoardChunk { board: &[1], segment: u32::MAX }.encode(1).is_err());
    assert!(MsaRange::new(u64::MAX, 2).is_err());
    assert!(MsaRange::new(0, 0).is_err());
}
#[test]
fn msa_firmware_cannot_widen_or_overlap_grant() {
    let mut b = Builder::new(Kind::Response, 1, wlfw::MSA_INFO);
    b.field(2, &[0; 4]).unwrap();
    let mut regions = vec![2];
    for _ in 0..2 {
        regions.extend_from_slice(&0x8df00000u64.to_le_bytes());
        regions.extend_from_slice(&0x80000u32.to_le_bytes());
        regions.push(0);
    }
    b.field(3, &regions).unwrap();
    let bytes = b.finish();
    assert_eq!(
        wlfw::msa_regions(Message::parse(&bytes).unwrap(), MsaRange::new(0x8df00000, 0x100000).unwrap()),
        Err(Error::Range)
    );
}
#[test]
fn remote_error_is_not_success() {
    let mut b = Builder::new(Kind::Response, 1, 0x24);
    b.field(2, &[1, 0, 94, 0]).unwrap();
    let raw = b.finish();
    assert_eq!(Message::parse(&raw).unwrap().status(), Err(Error::Remote { result: 1, error: 94 }));
}

#[test]
fn fifo_rejects_remote_corruption_and_ownership_changes() {
    use crate::fifo::{Fifo, Role, Shared};
    let mut memory = vec![0u32; 18];
    let region = unsafe { Shared::new(memory.as_mut_ptr().cast(), memory.len() * 4) }.unwrap();
    let mut fifo = Fifo::new(region, 8, 64, 0, 4, Role::Transmit).unwrap();
    assert_eq!(fifo.available().unwrap(), 48);
    fifo.write(&[1; 48]).unwrap();
    assert_eq!(fifo.available().unwrap(), 0);
    assert_eq!(fifo.write(&[2; 8]), Err(Error::Busy));
    fifo.read_notification().unwrap();
    assert_eq!(memory[0], 56);
    assert_eq!(fifo.read_notification(), Err(Error::Busy));
    memory[1] = 64;
    assert_eq!(fifo.available(), Err(Error::Range));
    memory[1] = 0;
    memory[0] = 0;
    assert_eq!(fifo.available(), Err(Error::Uncertain));
}
#[test]
fn fifo_rx_peek_wrap_does_not_advance_and_consume_is_bounded() {
    use crate::fifo::{Fifo, Role, Shared};
    let mut memory = vec![0u32; 18];
    memory[0] = 8;
    memory[1] = 56;
    for n in 0..16 {
        memory[n + 2] = (n as u32).to_le();
    }
    let region = unsafe { Shared::new(memory.as_mut_ptr().cast(), memory.len() * 4) }.unwrap();
    let mut fifo = Fifo::new(region, 8, 64, 0, 4, Role::Receive).unwrap();
    assert_eq!(fifo.available().unwrap(), 16);
    let peek = fifo.peek(0, 16).unwrap();
    let expected: Vec<_> = [14u32, 15, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(peek, expected);
    assert_eq!(memory[1], 56);
    assert_eq!(fifo.consume(24), Err(Error::Length));
    fifo.consume(16).unwrap();
    assert_eq!(memory[1], 8);
    assert_eq!(fifo.available().unwrap(), 0);
}
fn glink_control(command: u16, channel: u16, value: u32) -> Vec<u8> {
    crate::glink::Header { command, channel, value }.encode()
}
fn glink_opened() -> crate::glink::Endpoint {
    let mut endpoint = crate::glink::Endpoint::new(1).unwrap();
    endpoint.begin().unwrap();
    endpoint.receive(&glink_control(1, 1, 1)).unwrap();
    let mut remote = glink_control(2, 7, 7);
    remote.extend_from_slice(b"IPCRTR\0");
    remote.resize(16, 0);
    endpoint.receive(&remote).unwrap();
    let out = endpoint.receive(&glink_control(4, 1, 0)).unwrap();
    assert_eq!(out.event, crate::glink::Event::Opened);
    assert_eq!(out.transmit.len(), 5);
    endpoint
}
fn glink_data(command: u16, intent: u32, chunk: &[u8], left: usize) -> Vec<u8> {
    let mut b = glink_control(command, 7, intent);
    b.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
    b.extend_from_slice(&(left as u32).to_le_bytes());
    b.extend_from_slice(chunk);
    b.resize((b.len() + 7) & !7, 0);
    b
}
#[test]
fn glink_intents_are_reusable_only_after_matching_completion() {
    use crate::glink::{Event, Header};
    let mut ep = glink_opened();
    assert_eq!(ep.send(b"packet"), Err(Error::Busy));
    let mut intent = glink_control(5, 7, 1);
    intent.extend_from_slice(&8192u32.to_le_bytes());
    intent.extend_from_slice(&99u32.to_le_bytes());
    ep.receive(&intent).unwrap();
    assert!(ep.tx_drained());
    let frames = ep.send(b"packet").unwrap();
    assert!(!ep.tx_drained());
    assert_eq!(Header::parse(&frames[0]).unwrap().value, 99);
    assert_eq!(ep.send(b"packet"), Err(Error::Busy));
    assert!(ep.receive(&glink_control(14, 8, 99)).is_err());
    assert!(ep.receive(&glink_control(14, 7, 98)).is_err());
    assert!(!ep.tx_drained());
    ep.receive(&glink_control(14, 7, 99)).unwrap();
    assert!(ep.tx_drained());
    assert!(ep.receive(&glink_control(14, 7, 99)).is_err());
    assert!(ep.send(b"packet").is_ok());
    let done = ep.receive(&glink_data(9, 1, b"first", 4)).unwrap();
    assert_eq!(done.event, Event::None);
    assert!(ep.receive(&glink_data(12, 1, b"bad", 0)).is_err());
    let packet = ep.receive(&glink_data(12, 1, b"last", 0)).unwrap();
    assert_eq!(packet.event, Event::Packet(b"firstlast".to_vec()));
    assert_eq!(Header::parse(&packet.transmit[0]).unwrap().command, 14);
}
#[test]
fn glink_rejects_unbounded_count_and_unsolicited_intent_ack() {
    let mut ep = glink_opened();
    assert!(ep.receive(&glink_control(5, 7, u32::MAX)).is_err());
    assert!(ep.receive(&glink_control(8, 7, 1)).is_err());
    ep.request_intent(8192).unwrap();
    assert_eq!(ep.request_intent(8192), Err(Error::Busy));
    ep.receive(&glink_control(8, 7, 1)).unwrap();
    assert!(ep.request_intent(8192).is_ok());
}
#[test]
fn glink_qrtr_wlfw_discovery_and_request_round_trip() {
    use crate::glink::Event;
    use crate::qrtr::{RouteEvent, Router};
    let mut ep = glink_opened();
    let mut router = Router::new(LOCAL).unwrap();
    let _hello = router.begin().unwrap();
    let hello = qrtr::hello(3, 1).unwrap();
    let incoming = ep.receive(&glink_data(9, 1, &hello, 0)).unwrap();
    let Event::Packet(bytes) = incoming.event else { panic!("no RPMsg packet") };
    let result = router.receive(&bytes).unwrap();
    assert_eq!(result.transmit.len(), 2);
    assert!(router.receive(&bytes).unwrap().transmit.is_empty(), "no HELLO reply loop");
    let mut announce = vec![];
    for word in [4u32, 0x45, 1, 3, 0x123] {
        announce.extend_from_slice(&word.to_le_bytes());
    }
    let control = Packet {
        kind: 4,
        source: Address { node: 3, port: qrtr::CONTROL_PORT },
        destination: Address { node: 1, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &announce,
    }
    .encode()
    .unwrap();
    let incoming = ep.receive(&glink_data(9, 2, &control, 0)).unwrap();
    let Event::Packet(bytes) = incoming.event else { panic!("no RPMsg packet") };
    let result = router.receive(&bytes).unwrap();
    let RouteEvent::Found(server) = result.event else { panic!("no WLFW") };
    let mut qmi = Session::new(LOCAL, server).unwrap();
    let request = qmi.prepare(Request::Indications, 0, 100).unwrap();
    qmi.publish().unwrap();
    assert_eq!(Message::parse(Packet::parse(&request).unwrap().body).unwrap().id, wlfw::IND_REGISTER);
    let response = response(1, wlfw::IND_REGISTER);
    let incoming = ep.receive(&glink_data(9, 3, &response, 0)).unwrap();
    let Event::Packet(bytes) = incoming.event else { panic!("no RPMsg packet") };
    assert!(matches!(router.receive(&bytes).unwrap().event, RouteEvent::Data(_)));
    qmi.accept(&bytes).unwrap().status().unwrap();
    assert_eq!(qmi.state(), State::Idle);
}

fn remote_fifo_write(memory: &mut [u32], frame: &[u8]) {
    let length = (memory.len() - 2) * 4;
    let head = memory[0] as usize;
    assert_eq!(frame.len() & 7, 0);
    let p = memory.as_mut_ptr().cast::<u8>();
    for (n, b) in frame.iter().enumerate() {
        unsafe {
            p.add(8 + (head + n) % length).write_volatile(*b);
        }
    }
    memory[0] = ((head + frame.len()) % length) as u32;
}
#[test]
fn transport_fifo_backpressure_preserves_control_frames_and_indices() {
    use crate::{
        fifo::{Fifo, Role, Shared},
        glink::{Event, State},
        transport::Transport,
    };
    let mut tx = vec![0u32; 18];
    let mut rx = vec![0u32; 66];
    let tx_shared = unsafe { Shared::new(tx.as_mut_ptr().cast(), tx.len() * 4) }.unwrap();
    let rx_shared = unsafe { Shared::new(rx.as_mut_ptr().cast(), rx.len() * 4) }.unwrap();
    let tx_fifo = Fifo::new(tx_shared, 8, 64, 0, 4, Role::Transmit).unwrap();
    let rx_fifo = Fifo::new(rx_shared, 8, 256, 0, 4, Role::Receive).unwrap();
    let mut transport = Transport::new(tx_fifo, rx_fifo, 1).unwrap();
    let mut kicks = 0;
    let mut kick = || {
        kicks += 1;
        Ok(())
    };
    transport.begin().unwrap();
    assert_eq!(transport.poll(&mut kick).unwrap(), None);
    tx[1] = tx[0];
    remote_fifo_write(&mut rx, &glink_control(1, 1, 1));
    transport.poll(&mut kick).unwrap();
    tx[1] = tx[0];
    let mut open = glink_control(2, 7, 7);
    open.extend_from_slice(b"IPCRTR\0");
    open.resize(16, 0);
    remote_fifo_write(&mut rx, &open);
    transport.poll(&mut kick).unwrap();
    tx[1] = tx[0];
    remote_fifo_write(&mut rx, &glink_control(4, 1, 0));
    assert_eq!(transport.poll(&mut kick).unwrap(), Some(Event::Opened));
    assert_eq!(transport.state(), State::Open);
    // Three intent advertisements fit; READ_NOTIF uses its dedicated reserve.
    let published_head = tx[0];
    assert_ne!(published_head, tx[1]);
    tx[1] = published_head;
    assert_eq!(transport.poll(&mut kick).unwrap(), None);
    assert_eq!((tx[0] as usize + 64 - published_head as usize) % 64, 32, "remaining two advertisements only");
    assert_eq!(rx[1], rx[0]);
    assert!(kicks >= 8);
}
#[test]
fn transport_keeps_partial_data_command_unconsumed() {
    use crate::{
        fifo::{Fifo, Role, Shared},
        transport::Transport,
    };
    let mut tx = vec![0u32; 66];
    let mut rx = vec![0u32; 66];
    let tx_shared = unsafe { Shared::new(tx.as_mut_ptr().cast(), tx.len() * 4) }.unwrap();
    let rx_shared = unsafe { Shared::new(rx.as_mut_ptr().cast(), rx.len() * 4) }.unwrap();
    let mut transport = Transport::new(
        Fifo::new(tx_shared, 8, 256, 0, 4, Role::Transmit).unwrap(),
        Fifo::new(rx_shared, 8, 256, 0, 4, Role::Receive).unwrap(),
        1,
    )
    .unwrap();
    remote_fifo_write(&mut rx, &glink_control(9, 7, 1));
    assert_eq!(transport.poll(&mut || Ok(())).unwrap(), None);
    assert_eq!(rx[1], 0);
}

#[test]
fn ce_ownership_survives_deadline_and_rejects_unpublished_completion() {
    use crate::ce::SourceRing;
    let mut ring = SourceRing::new(4).unwrap();
    let (slot, _) = ring.prepare(0x1234000, 1024, 0xfff, 0x11).unwrap();
    assert_eq!(ring.complete(1), Err(Error::Correlation));
    assert_eq!(ring.cancel_prepared().unwrap(), 0x11);
    let (slot2, _) = ring.prepare(0x1234000, 1024, 1, 0x22).unwrap();
    assert_eq!(slot, slot2);
    ring.publish(slot2).unwrap();
    let (next, _) = ring.prepare(0x1235000, 1024, 2, 0x33).unwrap();
    ring.publish(next).unwrap();
    assert_eq!(ring.complete(3), Err(Error::Correlation));
    ring.timeout();
    assert_eq!(ring.prepare(0x1236000, 1024, 3, 0x44), Err(Error::Uncertain));
    assert_eq!(ring.complete(1).unwrap(), vec![0x22]);
    assert_eq!(ring.complete(2).unwrap(), vec![0x33]);
    assert_eq!(ring.prepare(0x1236000, 1024, 3, 0x44), Err(Error::Uncertain));
}
#[test]
fn ce_receive_does_not_trust_early_index_or_foreign_address() {
    use crate::ce;
    let mut descriptor = ce::receive(0x1234000).unwrap();
    assert_eq!(ce::completed_receive(&descriptor, 0x1234000, 2048).unwrap(), None);
    descriptor[8..10].copy_from_slice(&64u16.to_le_bytes());
    descriptor[10..12].copy_from_slice(&0xabc2u16.to_le_bytes());
    let done = ce::completed_receive(&descriptor, 0x1234000, 2048).unwrap().unwrap();
    assert_eq!(done.length, 64);
    assert_eq!(done.transfer, 0xabc);
    assert!(done.swapped);
    assert_eq!(ce::completed_receive(&descriptor, 0x1235000, 2048), Err(Error::Correlation));
    assert_eq!(ce::completed_receive(&descriptor, 0x1234000, 32), Err(Error::Range));
    assert!(ce::transmit(1 << 35, 1024, 0).is_err());
    assert!(ce::transmit(0x1000, 1024, 0x1000).is_err());
}

/// Item 421, the modem's crash text, is in the partition all hosts share.
#[test]
fn global_partition_holds_host_any_items_beside_pair_partition() {
    use crate::smem::{Item, Partition, Smem};
    let mut b = vec![0u8; 0x10000];
    let w32 = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let w16 = |b: &mut Vec<u8>, at: usize, v: u16| b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    w32(&mut b, 192, 1);
    w32(&mut b, 64 + 7 * 4, 12 << 16);
    let toc = b.len() - 4096;
    b[toc..toc + 4].copy_from_slice(b"$TOC");
    w32(&mut b, toc + 4, 1);
    w32(&mut b, toc + 8, 2);
    for (n, (offset, size, h0, h1)) in [(0x1000, 0x1000, 0, 1), (0x4000, 0x2000, 0xfffe, 0xfffe)].into_iter().enumerate() {
        let e = toc + 32 + n * 48;
        w32(&mut b, e, offset);
        w32(&mut b, e + 4, size);
        w16(&mut b, e + 12, h0);
        w16(&mut b, e + 14, h1);
        w32(&mut b, e + 16, 64);
    }
    let p = 0x4000;
    b[p..p + 4].copy_from_slice(b"$PRT");
    w16(&mut b, p + 4, 0xfffe);
    w16(&mut b, p + 6, 0xfffe);
    w32(&mut b, p + 8, 0x2000);
    w32(&mut b, p + 12, 0x40);
    w32(&mut b, p + 16, 0x2000);
    w16(&mut b, p + 32, 0xa5a5);
    w16(&mut b, p + 34, 421);
    w32(&mut b, p + 36, 16);
    w16(&mut b, p + 40, 5);
    b[p + 48..p + 59].copy_from_slice(b"mss: fatal\0");
    let header = [0..208, toc..b.len()];
    let smem = Smem::parse_sparse(&b, &header).unwrap();
    let global = Partition { offset: 0x4000, size: 0x2000, host0: 0xfffe, host1: 0xfffe, cacheline: 64 };
    assert_eq!(smem.global_geometry().unwrap(), Some(global));
    assert_eq!(smem.partition_geometry(1).unwrap().unwrap().offset, 0x1000);
    assert_eq!(smem.partition_geometry(5).unwrap(), Some(global));
    let valid = [0..208, 0x4000..0x6000, toc..b.len()];
    let item = global.item_sparse(&b, &valid, 421).unwrap().unwrap();
    assert_eq!(item, Item { offset: p + 48, size: 11, cached: false });
    assert_eq!(&b[item.offset..item.offset + item.size], b"mss: fatal\0");
    assert_eq!(global.item_sparse(&b, &header, 421), Err(Error::Missing));
    assert_eq!(global.item_ids_sparse(&b, &valid).unwrap(), vec![(421, false)]);
}
