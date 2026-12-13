extern crate std;
use super::*;
use bt_host::hci::{BufferSize, LeBufferSize, LocalVersion};
use bt_host::host::ControllerInfo;
use oscar_bluetooth_control::service::{Authority, Controller};
use oscar_bluetooth_control::switched::Switched;
use oscar_bluetooth_control::wire::{Reply, Request};
use oscar_bluetooth_control::{BackendKind, DiscoverRequest, DiscoveryState, Power};
use std::cell::RefCell;
use std::rc::Rc;
use std::vec;

/// Both ends of a datagram channel: what the program sent, and what the far end queued for it.
#[derive(Clone, Default)]
struct Pipe(Rc<RefCell<(VecDeque<Vec<u8>>, VecDeque<Vec<u8>>)>>);

impl Pipe {
    fn sent(&self) -> Vec<Vec<u8>> {
        self.0.borrow_mut().0.drain(..).collect()
    }
    fn give(&self, bytes: &[u8]) {
        self.0.borrow_mut().1.push_back(bytes.to_vec());
    }
}

impl Channel for Pipe {
    fn send(&mut self, bytes: &[u8]) -> bool {
        self.0.borrow_mut().0.push_back(bytes.to_vec());
        true
    }
    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        let m = self.0.borrow_mut().1.pop_front()?;
        buf[..m.len()].copy_from_slice(&m);
        Some(m.len())
    }
    fn failed(&self) -> bool {
        false
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(9);
    }
}

const CSR: link::Info = link::Info { vendor: 0x044e, product: 0x3001, release: 0x0525, bus: link::Bus::Usb, speed: 2 };

fn message(m: Message<'_>) -> Vec<u8> {
    link::encode(m).unwrap()
}

#[test]
fn the_link_follows_the_controller_and_drops_what_has_no_session() {
    let pipe = Pipe::default();
    let mut l = UsbLink::new(pipe.clone());
    l.query();
    assert_eq!(pipe.sent(), [b"BHCI\x01\x00\x04\x00".to_vec()]);
    // Nothing there: a command goes nowhere and an event is not taken.
    assert!(!l.send(PacketType::Command, &[3, 0x0c, 0]));
    pipe.give(&message(Message::Gone));
    pipe.give(&message(Message::Packet(link::Kind::Event, &[0x0e, 4, 1, 3, 0x0c, 0])));
    assert_eq!(l.presence(), Some(false));
    assert_eq!(l.recv(), None);
    assert_eq!(l.bad, 1);
    // It arrives: packets both ways.
    pipe.give(&message(Message::Info(CSR)));
    assert_eq!(l.presence(), Some(true));
    assert_eq!(l.info(), Some(CSR));
    assert!(l.send(PacketType::Command, &[3, 0x0c, 0]));
    assert_eq!(pipe.sent(), [message(Message::Packet(link::Kind::Command, &[3, 0x0c, 0]))]);
    pipe.give(&message(Message::Packet(link::Kind::Event, &[0x0e, 4, 1, 3, 0x0c, 0])));
    pipe.give(&message(Message::Packet(link::Kind::Acl, &[1, 0x20, 1, 0, 7])));
    assert_eq!(l.recv(), Some((PacketType::Event, vec![0x0e, 4, 1, 3, 0x0c, 0])));
    // It leaves with a packet unread, and comes back: the old session's packet is gone.
    pipe.give(&message(Message::Gone));
    pipe.give(&message(Message::Info(CSR)));
    assert_eq!((l.presence(), l.presence(), l.presence()), (Some(false), Some(true), None));
    assert_eq!(l.recv(), None);
    // Garbage is counted, not taken.
    pipe.give(b"BHCI\x02\x00\x01\x00");
    assert_eq!(l.recv(), None);
    assert_eq!(l.bad, 2);
}

#[test]
fn sleep_gate_does_not_overlook_a_queued_controller_or_consume_its_presence() {
    let pipe = Pipe::default();
    let mut l = UsbLink::new(pipe.clone());
    assert!(l.absent_for_sleep());
    pipe.give(&message(Message::Info(CSR)));
    assert!(!l.absent_for_sleep());
    assert_eq!(l.presence(), Some(true));
    assert!(!l.absent_for_sleep());
    pipe.give(&message(Message::Gone));
    assert!(!l.absent_for_sleep());
    assert_eq!(l.presence(), Some(false));
    assert!(l.absent_for_sleep());
}

#[test]
fn the_switch_speaks_acpids_wire() {
    let pipe = Pipe::default();
    let mut s = AcpiSwitch::new(pipe.clone());
    s.request(None);
    s.request(Some(true));
    s.request(Some(false));
    assert_eq!(pipe.sent(), [b"BTQ1\0\0\0\0".to_vec(), b"BTS1\x01\0\0\0".to_vec(), b"BTS1\0\0\0\0".to_vec()]);
    assert_eq!(s.answer(), None);
    pipe.give(b"BTV1\0\0\0\0\x01\0\0\0");
    pipe.give(b"DBV1\0\0\0\0\x01\0\0\0");
    pipe.give(b"BTV1\xea\xff\xff\xff\0\0\0\0");
    assert_eq!((s.answer(), s.answer(), s.answer()), (Some(Ok(true)), Some(Err(-22)), None));
}

/// A CSR 1.1 module behind usbd and acpid, as the machine has them: the program's whole path from SetPower to the
/// controller and back, through the two channels.
#[test]
fn power_on_start_up_and_off_through_both_channels() {
    let (usb, acpi) = (Pipe::default(), Pipe::default());
    let backend = Switched::new(UsbLink::new(usb.clone()), Some(AcpiSwitch::new(acpi.clone())), BackendKind::UsbHci, 0);
    let mut c = Controller::new(backend);
    assert_eq!(usb.sent(), [message(Message::Query)]);
    assert_eq!(acpi.sent(), [QUERY.to_vec()]);
    usb.give(&message(Message::Gone));
    acpi.give(b"BTV1\0\0\0\0\0\0\0\0");
    let mut now = 1_000_000;
    c.backend().poll(now);
    assert_eq!(c.status().power, Power::Off);
    let mut notes = c.backend().notes();

    c.handle(Authority::Manage, Request::SetPower(true), now).unwrap();
    assert_eq!(acpi.sent(), [set_request(true).to_vec()]);
    acpi.give(b"BTV1\0\0\0\0\x01\0\0\0");
    usb.give(&message(Message::Info(CSR)));
    let answers: [(u16, &[u8]); 5] = [
        (0x0c03, &[0]),
        (0x1001, &[0, 1, 0xbb, 1, 1, 0x0a, 0, 0xbb, 1]),
        (0x1009, &[0, 0x66, 0x55, 0x44, 0x5b, 0x02, 0x00]),
        (0x1005, &[0, 0xc0, 0, 0x40, 8, 0, 8, 0]),
        (0x1003, &[0, 0xff, 0xff, 0x0f, 0, 0, 0, 0, 0]),
    ];
    for (op, ret) in answers {
        now += 1_000_000;
        c.backend().poll(now);
        let sent = usb.sent();
        assert_eq!(sent.len(), 1, "{op:04x}");
        assert_eq!(&sent[0][9..11], op.to_le_bytes());
        let mut e = vec![0x0e, 3 + ret.len() as u8, 1];
        e.extend(op.to_le_bytes());
        e.extend(ret);
        usb.give(&message(Message::Packet(link::Kind::Event, &e)));
    }
    now += 1_000_000;
    c.backend().poll(now);
    assert_eq!(c.status().power, Power::On);
    notes.extend(c.backend().notes());
    let address = c.status().address;
    let text: Vec<String> = notes.iter().flat_map(|n| lines(n, Some(CSR), address)).collect();
    let text = text.join("\n");
    for want in [
        "btd: acpid says the module's power is off",
        "btd: acpid says the module's power is on",
        "btd: controller arrived: 044e:3001 release 5.25, USB full speed",
        "btd: HCI start-up done: Reset, Read_Local_Version_Information, Read_BD_ADDR, Read_Buffer_Size, Read_Local_Supported_Features",
        "btd: version: HCI 1.1 (revision 0x01bb), LMP 1.1 (subversion 0x01bb), manufacturer 10 (Cambridge Silicon Radio)",
        "btd: features ff ff 0f 00 00 00 00 00: encryption yes, RSSI inquiry no, EIR no, SSP no, LE no",
        "btd: buffers: ACL 192 bytes x 8, SCO 64 bytes x 8",
        "btd: own address present, OUI 00:02:5B",
        "btd: Bluetooth on (BR/EDR only)",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    // The address's lower half is never shown.
    assert!(!text.contains("5B:44") && !text.contains("55:66") && !text.contains("66:55"), "{text}");

    // A discovery with nobody about.
    let Ok(Reply::Discover(first)) = c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }), now)
    else {
        panic!()
    };
    now += 1_000_000;
    c.backend().poll(now);
    let sent = usb.sent();
    assert_eq!(&sent[0][9..11], [0x01, 0x04]);
    usb.give(&message(Message::Packet(link::Kind::Event, &[0x0f, 4, 0, 1, 0x01, 0x04])));
    usb.give(&message(Message::Packet(link::Kind::Event, &[0x01, 1, 0])));
    now += 1_000_000;
    c.backend().poll(now);
    let Ok(Reply::Discover(page)) =
        c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: first.generation, cursor: 0 }), now)
    else {
        panic!()
    };
    assert_eq!((page.state, page.entries.len()), (DiscoveryState::Complete, 0));
    let notes = c.backend().notes();
    assert_eq!(lines(&notes[0], None, None), ["btd: discovery done: 0 devices answered (0 BR/EDR, 0 LE)"]);

    // Off: acpid first, then the module leaves.
    c.handle(Authority::Manage, Request::SetPower(false), now).unwrap();
    assert_eq!(acpi.sent(), [set_request(false).to_vec()]);
    acpi.give(b"BTV1\0\0\0\0\0\0\0\0");
    usb.give(&message(Message::Gone));
    now += 1_000_000;
    c.backend().poll(now);
    assert_eq!(c.status().power, Power::Off);
    assert!(usb.sent().is_empty());
    let text: Vec<String> = c.backend().notes().iter().flat_map(|n| lines(n, None, None)).collect();
    assert_eq!(text, ["btd: acpid says the module's power is off", "btd: controller left"]);
}

#[test]
fn an_le_controller_says_so() {
    let info = ControllerInfo {
        version: LocalVersion { hci_version: 12, hci_subversion: 1, lmp_version: 12, company_id: 15, lmp_subversion: 2 },
        buffer: BufferSize { acl_length: 1021, sco_length: 64, acl_packets: 8, sco_packets: 1 },
        le_buffer: LeBufferSize { acl_length: 251, acl_packets: 15 },
        acl_length: 251,
        acl_packets: 15,
        shared_buffers: false,
        public_address_set: false,
        le: true,
        features: None,
    };
    let text = lines(&Note::Host(Notice::Ready(info)), None, None).join("\n");
    assert!(text.contains("LE_Read_Buffer_Size") && text.contains("HCI 5.3") && text.contains("(Broadcom)"), "{text}");
    assert!(text.contains("LE ACL 251 bytes x 15") && text.contains("own address absent") && text.contains("LE and BR/EDR"));
}
