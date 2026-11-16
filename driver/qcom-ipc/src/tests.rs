//! Wire and FIFO tests for the transport, moved here with the modules from wcn3990 and qcom-mss.
use crate::{
    Error,
    qmi::{Builder, Kind, Message},
    qrtr::{self, Address, Packet},
};
use alloc::{vec, vec::Vec};
const LOCAL: Address = Address { node: 1, port: 0x4000 };
const REMOTE: Address = Address { node: 3, port: 0x123 };
fn packet(body: &[u8]) -> Vec<u8> {
    Packet { kind: 1, source: REMOTE, destination: LOCAL, confirm_rx: false, body }.encode().unwrap()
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

mod smp2p_tests {
    use alloc::vec::Vec;

#[test]
fn smp2p_wire_and_bounds_match_modem_edge() {
    use crate::smp2p::*;
    let mut b = outbound_image();
    b[8..12].copy_from_slice(&1u32.to_le_bytes()); // remote1 -> APPS0
    b[20..36].fill(0);
    b[20..32].copy_from_slice(b"slave-kernel");
    b[36..40].copy_from_slice(&6u32.to_le_bytes());
    let s = Snapshot::parse(&b).unwrap().unwrap();
    assert_eq!(s.slave_kernel, Some(6));
    b[14..16].copy_from_slice(&17u16.to_le_bytes());
    assert_eq!(Snapshot::parse(&b), Err(Error::Range));
    b[14..16].copy_from_slice(&1u16.to_le_bytes());
    b[20..36].fill(b'x');
    assert_eq!(Snapshot::parse(&b), Err(Error::Format));
    b[4] = 0;
    assert_eq!(Snapshot::parse(&b), Ok(None));
}

#[test]
fn stale_smp2p_ready_is_not_a_fresh_irq() {
    use crate::smp2p::*;
    let ready = Snapshot { features: 1, flags: 0, valid_entries: 1, slave_kernel: Some(6) };
    let mut receiver = unsafe { Receiver::before_boot(7, Some(ready)) }.unwrap();
    let e = receiver.observe(7, Some(ready), 0).unwrap();
    assert!(!e.qualified);
    assert_eq!(e.rising, 0);
    receiver.observe(7, None, 0).unwrap(); // actual publication withdrawal observed
    let e = receiver.observe(7, Some(ready), 0).unwrap();
    assert!(e.qualified);
    assert_eq!(e.rising, 6);
    assert_eq!(e.events()[1], Some(Event::Ready));
    assert_eq!(e.events()[2], Some(Event::Handover));
    let reboot = Snapshot { flags: 1, ..ready };
    let e = receiver.observe(7, Some(reboot), 0).unwrap();
    assert!(e.restart);
    assert_eq!(e.rising, 0);
    assert_eq!(receiver.observe(7, Some(reboot), 0), Err(Error::Uncertain));
}

#[test]
fn proven_absent_smp2p_baseline_and_ssr_ack_are_bounded() {
    use crate::smp2p::*;
    let ready = Snapshot { features: 1, flags: 1, valid_entries: 1, slave_kernel: Some(2) };
    let mut receiver = unsafe { Receiver::before_boot(7, None) }.unwrap();
    assert_eq!(receiver.observe(8, Some(ready), 0), Err(Error::Epoch));
    let e = receiver.observe(7, Some(ready), 0x80).unwrap();
    assert!(e.qualified);
    assert_eq!(e.rising, 2);
    assert_eq!(e.ack_flags, Some(0x82));
    assert_eq!(receiver.observe(7, Some(ready), 0x82).unwrap().ack_flags, None);
}

#[test]
fn volatile_smp2p_scopes_publish_version_last_and_never_write_remote() {
    use crate::{
        smp2p::*,
        smp2p_volatile::{Local, Remote, State},
    };
    #[repr(align(4))]
    struct Backing([u8; ITEM_BYTES]);
    let mut bytes = Backing([0x5a; ITEM_BYTES]);
    let pointer = bytes.0.as_mut_ptr();
    let mut local = unsafe { Local::new(pointer, ITEM_BYTES, &bytes, 7) }.unwrap();
    assert_eq!(local.publish_initial(), Ok(true));
    assert_eq!(local.state(), State::Published);
    let readback: Vec<u8> = (0..ITEM_BYTES).map(|i| unsafe { pointer.add(i).read_volatile() }).collect();
    assert_eq!(readback, outbound_image());
    assert_eq!(local.publish_initial(), Err(Error::State));
    assert_eq!(local.negotiate_features(0), Ok(true));
    assert_eq!(local.negotiate_features(0), Ok(false));
    assert_eq!(local.acknowledge_restart(true), Ok(true));
    assert_eq!(local.acknowledge_restart(true), Ok(false));
    assert_eq!(unsafe { pointer.add(16).cast::<u32>().read_volatile() }, 2);
    drop(local);
    // Emulate remote firmware-owned allocation in ordinary host test memory.
    bytes.0 = outbound_image();
    bytes.0[8..12].copy_from_slice(&1u32.to_le_bytes());
    bytes.0[20..36].fill(0);
    bytes.0[20..32].copy_from_slice(b"slave-kernel");
    bytes.0[36..40].copy_from_slice(&2u32.to_le_bytes());
    let before = bytes.0;
    let remote = unsafe { Remote::new(bytes.0.as_ptr(), ITEM_BYTES, &bytes, 7) }.unwrap();
    assert_eq!(remote.snapshot().unwrap().unwrap().slave_kernel, Some(2));
    assert_eq!(bytes.0, before);
}
}

#[test]
fn an_open_glink_channel_survives_save_and_load() {
    let ep = glink_opened();
    let mut w = crate::save::Writer::new();
    ep.save(&mut w).unwrap();
    let saved = w.finish();
    let mut r = crate::save::Reader::new(&saved);
    let mut again = crate::glink::Endpoint::load(&mut r).unwrap();
    assert!(r.done());
    assert_eq!(again.state(), crate::glink::State::Open);
    // A packet on an intent the first run advertised arrives on the second.
    let out = again.receive(&glink_data(9, 1, &packet(b"abc"), 0)).unwrap();
    assert!(matches!(out.event, crate::glink::Event::Packet(_)));
    assert!(crate::glink::Endpoint::load(&mut crate::save::Reader::new(&saved[..saved.len() - 1])).is_err());
    let fresh = crate::glink::Endpoint::new(1).unwrap();
    assert_eq!(fresh.save(&mut crate::save::Writer::new()), Err(Error::Busy), "only an open channel is carried");
}

#[test]
fn a_router_keeps_its_ports_across_save_and_load() {
    let mut router = crate::router::Router::new(1).unwrap();
    let port = router.open(16).unwrap();
    let mut w = crate::save::Writer::new();
    router.save(&mut w).unwrap();
    let saved = w.finish();
    let mut r = crate::save::Reader::new(&saved);
    let mut again = crate::router::Router::load(&mut r).unwrap();
    assert!(r.done());
    assert_eq!(again.port(port).map(|p| p.service), Some(16));
    assert_eq!(again.open(16).unwrap(), port + 1, "port numbers continue, never reused");
}

#[test]
fn a_qualified_smp2p_receiver_resumes_and_an_unqualified_one_is_not_saved() {
    use crate::smp2p::*;
    let ready = Snapshot { features: 1, flags: 0, valid_entries: 1, slave_kernel: Some(6) };
    // SAFETY: test receivers.
    let mut receiver = unsafe { Receiver::before_boot(7, None) }.unwrap();
    let fresh = unsafe { Receiver::before_boot(7, Some(ready)) }.unwrap();
    assert_eq!(fresh.save(), None);
    receiver.observe(7, Some(ready), 0).unwrap();
    let saved = receiver.save().unwrap();
    let mut again = unsafe { Receiver::resume(saved) }.unwrap();
    assert!(again.qualified_ready());
    let e = again.observe(7, Some(ready), 0).unwrap();
    assert_eq!(e.rising, 0, "no edge is replayed");
    let fatal = Snapshot { slave_kernel: Some(7), ..ready };
    assert_eq!(again.observe(7, Some(fatal), 0).unwrap().rising, 1);
}

/// A cold start: no remote item at the baseline, nothing while the modem boots, then ready. The receiver qualifies
/// that way on every first boot and must still be saved for a handoff (the 6T's boot 36 lost the modem here).
#[test]
fn a_receiver_that_qualified_from_an_unpublished_item_is_saved() {
    use crate::smp2p::*;
    let ready = Snapshot { features: 1, flags: 0, valid_entries: 1, slave_kernel: Some(6) };
    // SAFETY: a test receiver.
    let mut receiver = unsafe { Receiver::before_boot(7, None) }.unwrap();
    receiver.observe(7, None, 0).unwrap();
    assert!(receiver.observe(7, Some(ready), 0).unwrap().qualified);
    let saved = receiver.save().expect("a qualified receiver is saved");
    let mut again = unsafe { Receiver::resume(saved) }.unwrap();
    assert!(again.qualified_ready());
    assert_eq!(again.observe(7, Some(ready), 0).unwrap().rising, 0);
}
