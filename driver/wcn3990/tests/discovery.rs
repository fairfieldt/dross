//! Real Endpoint/Router discovery; the edge models FIFO ownership and faults.
extern crate alloc;
pub use wcn3990::*;
#[path = "../src/discovery.rs"]
mod discovery;
use discovery::{Discovery, Edge, State};
use std::collections::VecDeque;
#[derive(Default)]
struct Pipe {
    rx: VecDeque<u8>,
    tx: Vec<Vec<u8>>,
    busy: bool,
    uncertain: bool,
    consume_fault: bool,
    notifications: usize,
    kicks: usize,
}
impl Edge for Pipe {
    fn write(&mut self, b: &[u8]) -> Result<()> {
        if self.busy {
            return Err(Error::Busy);
        }
        self.tx.push(b.to_vec());
        if self.uncertain { Err(Error::Uncertain) } else { Ok(()) }
    }
    fn read_notification(&mut self) -> Result<()> {
        self.notifications += 1;
        Ok(())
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
        if self.consume_fault {
            return Err(Error::Uncertain);
        }
        if n > self.rx.len() {
            return Err(Error::Length);
        }
        self.rx.drain(..n);
        Ok(())
    }
    fn kick(&mut self) -> Result<()> {
        self.kicks += 1;
        Ok(())
    }
}
fn command(c: u16, ch: u16, v: u32) -> Vec<u8> {
    glink::Header { command: c, channel: ch, value: v }.encode()
}
fn inject(p: &mut Pipe, b: Vec<u8>) {
    p.rx.extend(b)
}
fn pump(d: &mut Discovery, p: &mut Pipe) -> Result<Option<qrtr::Server>> {
    for _ in 0..64 {
        let found = d.poll(p)?;
        if found.is_some() {
            return Ok(found);
        }
        if p.rx.is_empty() {
            return d.poll(p);
        }
    }
    Ok(None)
}
fn open() -> (Discovery, Pipe) {
    let mut d = Discovery::new().unwrap();
    let mut p = Pipe::default();
    d.begin().unwrap();
    d.poll(&mut p).unwrap();
    inject(&mut p, command(1, 1, 1));
    let mut b = command(2, 7, 7);
    b.extend_from_slice(b"IPCRTR\0");
    b.resize(16, 0);
    inject(&mut p, b);
    inject(&mut p, command(4, 1, 0));
    pump(&mut d, &mut p).unwrap();
    assert_eq!(d.state(), State::Looking);
    (d, p)
}
fn intent(p: &mut Pipe) {
    let mut b = command(5, 7, 1);
    b.extend_from_slice(&1024u32.to_le_bytes());
    b.extend_from_slice(&55u32.to_le_bytes());
    inject(p, b)
}
fn packet(kind: u32, service: u32, version: u32) -> Vec<u8> {
    let mut body = Vec::new();
    for w in [kind, service, version, 2, 42] {
        body.extend_from_slice(&w.to_le_bytes())
    }
    let mut b = qrtr::Packet {
        kind,
        source: qrtr::Address { node: 2, port: qrtr::CONTROL_PORT },
        destination: qrtr::Address { node: 1, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .unwrap();
    b[12..16].copy_from_slice(&0xffffu32.to_le_bytes());
    b[28..32].copy_from_slice(&0xffffu32.to_le_bytes());
    if kind == 2 {
        b[24..28].copy_from_slice(&0u32.to_le_bytes());
    }
    b
}
fn data(p: &mut Pipe, packet: Vec<u8>) {
    let mut b = command(9, 7, 1);
    b.extend_from_slice(&(packet.len() as u32).to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend(packet);
    b.resize((b.len() + 7) & !7, 0);
    inject(p, b)
}
fn ready() -> (Discovery, Pipe, qrtr::Server) {
    let (mut d, mut p) = open();
    intent(&mut p);
    pump(&mut d, &mut p).unwrap();
    inject(&mut p, command(14, 7, 55));
    pump(&mut d, &mut p).unwrap();
    data(&mut p, packet(2, 0, 0));
    pump(&mut d, &mut p).unwrap();
    inject(&mut p, command(14, 7, 55));
    pump(&mut d, &mut p).unwrap();
    data(&mut p, packet(4, 0x45, 1));
    let s = pump(&mut d, &mut p).unwrap().unwrap();
    (d, p, s)
}
#[test]
fn real_negotiation_requires_peer_hello_and_actual_wlfw_announcement() {
    let (d, p, s) = ready();
    assert_eq!(d.server(), Some(s));
    assert_eq!(s.service, 0x45);
    assert_eq!(s.address, qrtr::Address { node: 2, port: 42 });
    assert_eq!(d.local(), qrtr::Address { node: 1, port: 1 });
    assert_eq!(d.observed().servers,1);
    assert_eq!(d.observed().services,[0,32]);
    assert_eq!(d.observed().wlfw,Some(s));
    let mut packets = 0;
    for frame in &p.tx {
        if glink::Header::parse(frame).unwrap().command == 9 {
            packets += 1;
            let n = u32::from_le_bytes(frame[8..12].try_into().unwrap()) as usize;
            let b = &frame[16..16 + n];
            let h = qrtr::Packet::parse(b).unwrap();
            if packets == 1 {
                if let Ok(path) = std::env::var("WLFW_C_VECTORS") {
                    let text = std::fs::read_to_string(path).unwrap();
                    let hex = text.lines().find_map(|l| l.strip_prefix("legacy_hello ")).unwrap();
                    let expected = (0..hex.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                        .collect::<Vec<_>>();
                    assert_eq!(b, expected);
                }
            }
            assert!(matches!(h.kind, 2 | 7));
            assert_eq!(u32::from_le_bytes(b[12..16].try_into().unwrap()), 0xffff);
            assert_eq!(u32::from_le_bytes(b[28..32].try_into().unwrap()), 0xffff);
        }
    }
    assert_eq!(packets, 2);
}

#[test]
fn r11_zero_features_and_reuse_completion_preserve_real_intent_custody() {
    let mut d = Discovery::new().unwrap();
    let mut p = Pipe::default();
    d.begin().unwrap();
    d.poll(&mut p).unwrap();
    // Actual R11 offers only BIT(2); host BIT(0) negotiates to zero.
    inject(&mut p, command(0, 1, 4));
    inject(&mut p, command(1, 1, 0));
    let mut b = command(2, 7, 7);
    b.extend_from_slice(b"IPCRTR\0"); b.resize(16,0); inject(&mut p,b);
    inject(&mut p,command(4,1,0)); pump(&mut d,&mut p).unwrap();
    assert_eq!(d.state(),State::Looking);
    intent(&mut p); pump(&mut d,&mut p).unwrap();
    // Reusable remote TX completion is independent of feature bit0.
    inject(&mut p,command(14,7,55));pump(&mut d,&mut p).unwrap();
    data(&mut p,packet(2,0,0));pump(&mut d,&mut p).unwrap();
    inject(&mut p,command(14,7,55));pump(&mut d,&mut p).unwrap();
    // Zero-feature local intents are consumed once. Use the second real intent.
    let mut b=command(9,7,2);let packet=packet(4,0x45,1);
    b.extend_from_slice(&(packet.len()as u32).to_le_bytes());b.extend_from_slice(&0u32.to_le_bytes());b.extend(packet);b.resize((b.len()+7)&!7,0);inject(&mut p,b);
    assert_eq!(pump(&mut d,&mut p).unwrap().unwrap().service,0x45);
    let completions:Vec<_>=p.tx.iter().filter_map(|f|{let h=glink::Header::parse(f).unwrap();(h.command==6||h.command==14).then_some((h.command,h.value))}).collect();
    assert_eq!(completions,vec![(6,1),(6,2)]);
}

#[test]
fn zero_feature_reuse_still_requires_matching_outstanding_intent() {
    fn endpoint()->glink::Endpoint{
        let mut e=glink::Endpoint::new(1).unwrap();e.begin().unwrap();
        e.receive(&command(0,1,4)).unwrap();e.receive(&command(1,1,0)).unwrap();
        let mut b=command(2,7,7);b.extend_from_slice(b"IPCRTR\0");b.resize(16,0);e.receive(&b).unwrap();e.receive(&command(4,1,0)).unwrap();
        let mut b=command(5,7,1);b.extend_from_slice(&1024u32.to_le_bytes());b.extend_from_slice(&55u32.to_le_bytes());e.receive(&b).unwrap();e
    }
    let mut e=endpoint();assert!(e.receive(&command(14,7,55)).is_err());
    e.send(b"hello").unwrap();assert!(e.receive(&command(14,8,55)).is_err());assert!(e.receive(&command(14,7,56)).is_err());
    e.receive(&command(14,7,55)).unwrap();assert!(e.receive(&command(14,7,55)).is_err());
    e.send(b"next").unwrap();e.receive(&command(6,7,55)).unwrap();assert!(e.receive(&command(14,7,55)).is_err());
    // Each local zero-feature intent is returned once, then a genuine request
    // allocates/advertises the next bounded ID. No silent intent resurrection.
    for id in 1..=5 {
        let mut b=command(9,7,id);b.extend_from_slice(&1u32.to_le_bytes());b.extend_from_slice(&0u32.to_le_bytes());b.push(0xaa);b.resize(24,0);
        let out=e.receive(&b).unwrap();assert!(out.transmit.iter().any(|f|f==&command(6,1,id)));
        assert!(e.receive(&b).is_err());
    }
    let out=e.receive(&command(7,7,1024)).unwrap();
    assert_eq!(out.transmit.last(),Some(&command(8,1,1)));
    let advertised=out.transmit.iter().find(|f|glink::Header::parse(f).unwrap().command==5).unwrap();
    assert_eq!(u32::from_le_bytes(advertised[12..16].try_into().unwrap()),6);
    let denied=e.receive(&command(7,7,glink::PACKET_LIMIT as u32+1)).unwrap();
    assert_eq!(denied.transmit.last(),Some(&command(8,1,0)));
}
#[test]
fn version_or_channel_open_never_fabricates_wlfw() {
    let (mut d, mut p) = open();
    assert!(pump(&mut d, &mut p).unwrap().is_none());
    assert_eq!(d.server(), None);
}
#[test]
fn announcement_before_hello_quarantines_without_publishing_endpoint() {
    let (mut d, mut p) = open();
    data(&mut p, packet(4, 0x45, 1));
    assert_eq!(pump(&mut d, &mut p), Err(Error::Correlation));
    assert_eq!(d.state(), State::Uncertain);
    assert_eq!(d.server(), None);
}
#[test]
fn no_remote_intent_means_no_ready_even_with_received_service() {
    let (mut d, mut p) = open();
    data(&mut p, packet(2, 0, 0));
    pump(&mut d, &mut p).unwrap();
    data(&mut p, packet(4, 0x45, 1));
    assert!(pump(&mut d, &mut p).unwrap().is_none());
    assert_eq!(d.server(), None);
    intent(&mut p);
    pump(&mut d, &mut p).unwrap();
    inject(&mut p, command(14, 7, 55));
    assert!(pump(&mut d, &mut p).unwrap().is_some());
}
#[test]
fn wrong_service_or_version_does_not_complete_and_removal_revokes_found() {
    let (mut d, mut p, s) = ready();
    data(&mut p, packet(5, s.service, s.instance));
    assert!(pump(&mut d, &mut p).unwrap().is_none());
    assert_eq!(d.server(), None);
    data(&mut p, packet(4, 0x46, 1));
    assert!(pump(&mut d, &mut p).unwrap().is_none());
    data(&mut p, packet(4, 0x45, 2));
    assert!(pump(&mut d, &mut p).unwrap().is_none());
    assert_eq!(d.server(), None);
}
/// A name-service record from a named node. The helper above always says
/// node 2, which is what a second node on a link would look like. The modem on
/// this device *is* node 0: the census in
/// results/oneplus-6/port-20261111/gps-gate-1 reads service 69 v1 at node 0
/// port 82 and 16 v2 at node 0 port 70. A router that will not accept an
/// announcement from node 0 has no peer at all.
fn record(p: &mut Pipe, node: u32, kind: u32, service: u32, version: u32) {
    let mut body = Vec::new();
    for w in [kind, service, version, node, 42] {
        body.extend_from_slice(&w.to_le_bytes())
    }
    let mut b = qrtr::Packet {
        kind,
        source: qrtr::Address { node, port: qrtr::CONTROL_PORT },
        destination: qrtr::Address { node: 1, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .unwrap();
    b[12..16].copy_from_slice(&0xffffu32.to_le_bytes());
    b[28..32].copy_from_slice(&0xffffu32.to_le_bytes());
    if kind == 2 {
        b[24..28].copy_from_slice(&0u32.to_le_bytes());
    }
    data(p, b)
}
#[test]
fn the_census_this_device_gives_is_found_on_the_modems_own_node() {
    // b18d0dcd failed the Wi-Fi gate exactly this way: the census said service
    // 69 was there, `observed.wlfw` said it had been parsed, and the run still
    // waited until its deadline, because the router kept refusing a server that
    // lives on node 0. Reproduced with the service numbers the device actually
    // announces, WLFW among them and three after it, so a router that stops at
    // the first surprise cannot pass.
    let (mut d, mut p) = open();
    intent(&mut p);
    pump(&mut d, &mut p).unwrap();
    inject(&mut p, command(14, 7, 55));
    pump(&mut d, &mut p).unwrap();
    record(&mut p, 0, 2, 0, 0);
    pump(&mut d, &mut p).unwrap();
    inject(&mut p, command(14, 7, 55));
    pump(&mut d, &mut p).unwrap();
    for service in [
        1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 15, 16, 17, 18, 21, 22, 23, 24, 26, 29, 33, 34, 36, 41, 42, 43, 47,
        48, 49, 50, 51, 54, 55, 66, 68, 69, 71, 74, 77,
    ] {
        record(&mut p, 0, 4, service, 1);
    }
    let s = pump(&mut d, &mut p)
        .unwrap()
        .expect("the WLFW announcement on the modem's own node is the service this run waits for");
    assert_eq!(s.service, 0x45);
    assert_eq!(s.address.node, 0);
    // Nothing here is traffic the router should have walked past: every record
    // is one it is meant to read. A non-zero count on this run is a bug.
    assert_eq!(d.observed().stray, 0);
    assert_eq!(d.observed().wlfw, Some(s));
}
#[test]
fn a_reannouncement_is_silence_and_a_changed_server_is_service_loss() {
    let (mut d, mut p, s) = ready();
    // The same server announced again says nothing new. The single-service
    // router noticed it already had this one and returned quietly; a run that
    // treated its own repetition as a new service would republish on every
    // announcement the modem makes for its own reasons.
    data(&mut p, packet(4, 0x45, 1));
    assert_eq!(pump(&mut d, &mut p), Ok(Some(s)));
    assert_eq!(d.server(), Some(s));
    // The same service at another port is the modem restarting it. The router
    // follows that, because a session that holds a port to a service wants the
    // new address; this run may not, because its MSA ranges, its handshake
    // stage and any firmware it has already loaded describe the server it
    // bound. So the run ends, as it did with the single-service router.
    // The port is the last word of the record; the helper always says 42.
    let mut moved = packet(4, 0x45, 1);
    moved[48..52].copy_from_slice(&43u32.to_le_bytes());
    data(&mut p, moved);
    assert_eq!(pump(&mut d, &mut p), Err(Error::Duplicate));
}
#[test]
fn uncertain_published_write_is_never_replayed() {
    let mut d = Discovery::new().unwrap();
    d.begin().unwrap();
    let mut p = Pipe { uncertain: true, ..Pipe::default() };
    assert_eq!(d.poll(&mut p), Err(Error::Uncertain));
    assert_eq!(p.tx.len(), 1);
    assert_eq!(d.poll(&mut p), Err(Error::Uncertain));
    assert_eq!(p.tx.len(), 1);
}
#[test]
fn backpressure_requests_one_reserved_notification_and_retains_frame() {
    let mut d = Discovery::new().unwrap();
    d.begin().unwrap();
    let mut p = Pipe { busy: true, ..Pipe::default() };
    for _ in 0..3 {
        d.poll(&mut p).unwrap();
    }
    assert_eq!(p.notifications, 1);
    assert!(p.tx.is_empty());
    p.busy = false;
    d.poll(&mut p).unwrap();
    assert_eq!(p.tx.len(), 1);
}
#[test]
fn receive_failure_keeps_unconsumed_command_and_poisoned_protocol() {
    let (mut d, mut p) = open();
    data(&mut p, packet(2, 0, 0));
    let n = p.rx.len();
    p.consume_fault = true;
    assert_eq!(pump(&mut d, &mut p), Err(Error::Uncertain));
    assert_eq!(p.rx.len(), n);
    assert_eq!(d.state(), State::Uncertain);
}
#[test]
fn vendor_optional_header_units_are_never_guessed() {
    let (mut d, mut p) = open();
    let mut packet = vec![0u8; 40];
    packet[0] = 3;
    packet[1] = 2;
    packet[3] = 1;
    packet[4..8].copy_from_slice(&20u32.to_le_bytes());
    packet[10..12].copy_from_slice(&0xffffu16.to_le_bytes());
    packet[14..16].copy_from_slice(&0xffffu16.to_le_bytes());
    packet[20..24].copy_from_slice(&2u32.to_le_bytes());
    data(&mut p, packet);
    assert_eq!(pump(&mut d, &mut p), Err(Error::Unsupported));
    assert_eq!(d.server(), None);
}

#[test]
fn diagnostic_service_cache_is_bounded_and_never_changes_ready_selection(){
    let (mut d,mut p)=open();intent(&mut p);pump(&mut d,&mut p).unwrap();
    inject(&mut p,command(14,7,55));pump(&mut d,&mut p).unwrap();data(&mut p,packet(2,0,0));pump(&mut d,&mut p).unwrap();inject(&mut p,command(14,7,55));pump(&mut d,&mut p).unwrap();
    for service in 0..=129 {data(&mut p,packet(4,service,2));assert_eq!(pump(&mut d,&mut p).unwrap(),None);}
    let o=d.observed();assert_eq!(o.servers,130);assert_eq!(o.services,[u64::MAX,u64::MAX]);assert_eq!(o.higher_services,2);
    assert_eq!(o.wlfw.unwrap().service,0x45);assert_eq!(o.wlfw.unwrap().instance,2);assert_eq!(d.server(),None);
    // The census names the four services a run is judged on, in order, and
    // leaves the rest to the bitmap.
    assert_eq!(
        o.named.map(|server| server.map(|server| server.service)),
        [Some(2), Some(3), Some(16), Some(0x45)]
    );
    assert!(o.named.iter().all(|server| server.unwrap().instance == 2));
}
/// The modem service's handoff (5.3): a link saved between frames resumes in the next run with its open channel,
/// the modem's node and its announced server, and goes on routing the modem's records.
#[test]
fn a_saved_link_resumes_with_its_channel_router_and_server() {
    let (d, mut p, s) = ready();
    let mut w = save::Writer::new();
    d.save(&mut w).unwrap();
    let saved = w.finish();
    let mut r = save::Reader::new(&saved);
    let mut again = Discovery::load(&mut r).unwrap();
    assert!(r.done());
    assert_eq!(again.state(), State::Found);
    assert_eq!(again.server(), Some(s));
    data(&mut p, packet(5, s.service, s.instance));
    assert!(pump(&mut again, &mut p).unwrap().is_none());
    assert_eq!(again.server(), None, "the resumed router still follows the modem's records");
    assert!(Discovery::load(&mut save::Reader::new(&saved[..saved.len() - 2])).is_err());
}
