extern crate std;
use super::*;
use crate::service::{Authority, Controller};
use crate::wire::{Reply, Request};
use bt_host::hci::PacketType;
use std::collections::VecDeque;
use std::vec;

const MS: u64 = 1_000_000;

/// The C1MSX's module as usbd presents it: there only while powered, answering as CSR's 1.1
/// firmware does.
#[derive(Default)]
struct Usb {
    present: bool,
    news: VecDeque<bool>,
    to_host: VecDeque<Vec<u8>>,
    /// Commands the controller received, by opcode.
    commands: Vec<u16>,
    /// Commands sent while no controller was there.
    lost: u32,
    /// Answers nothing (a controller whose firmware hangs).
    mute: bool,
}

impl Usb {
    fn arrive(&mut self) {
        self.present = true;
        self.news.push_back(true);
    }
    fn leave(&mut self) {
        self.present = false;
        self.to_host.clear();
        self.news.push_back(false);
    }
}

fn complete(op: u16, ret: &[u8]) -> Vec<u8> {
    let o = op.to_le_bytes();
    let mut e = vec![0x0E, 3 + ret.len() as u8, 1, o[0], o[1]];
    e.extend_from_slice(ret);
    e
}

impl Link for Usb {
    fn send(&mut self, kind: PacketType, p: &[u8]) -> bool {
        assert_eq!(kind, PacketType::Command);
        if !self.present {
            self.lost += 1;
            return true;
        }
        let op = u16::from_le_bytes([p[0], p[1]]);
        self.commands.push(op);
        if self.mute {
            return true;
        }
        match op {
            0x0C03 => self.to_host.push_back(complete(op, &[0])),
            0x1001 => self.to_host.push_back(complete(op, &[0, 1, 0xBB, 1, 1, 0x0A, 0, 0xBB, 1])),
            0x1009 => self.to_host.push_back(complete(op, &[0, 0x66, 0x55, 0x44, 0x5B, 0x02, 0x00])),
            0x1005 => self.to_host.push_back(complete(op, &[0, 0xC0, 0, 0x40, 8, 0, 8, 0])),
            0x1003 => self.to_host.push_back(complete(op, &[0, 0xFF, 0xFF, 0x0F, 0, 0, 0, 0, 0])),
            0x0401 => {
                self.to_host.push_back(vec![0x0F, 4, 0, 1, 0x01, 0x04]);
                let mut r = vec![0x02, 15, 1, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 1, 0, 0, 0x40, 0x25, 0x00, 0x34, 0x12];
                self.to_host.push_back(core::mem::take(&mut r));
                self.to_host.push_back(vec![0x01, 1, 0]);
            }
            0x0419 => {
                self.to_host.push_back(vec![0x0F, 4, 0, 1, 0x19, 0x04]);
                let mut e = vec![0x07, 255, 0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
                let mut name = b"Keys".to_vec();
                name.resize(248, 0);
                e.extend(name);
                self.to_host.push_back(e);
            }
            other => panic!("unexpected command {other:04x}"),
        }
        true
    }
    fn recv(&mut self) -> Option<(PacketType, Vec<u8>)> {
        self.to_host.pop_front().map(|p| (PacketType::Event, p))
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(7);
    }
}

impl Removable for Usb {
    fn presence(&mut self) -> Option<bool> {
        self.news.pop_front()
    }
    fn query(&mut self) {
        let here = self.present;
        self.news.push_back(here);
    }
}

/// acpid's `bluetooth` channel: answers at once, or never, or refuses.
#[derive(Default)]
struct Spic {
    on: bool,
    requests: Vec<Option<bool>>,
    answers: VecDeque<core::result::Result<bool, i32>>,
    silent: bool,
    refuse: bool,
}

impl Switch for Spic {
    fn request(&mut self, on: Option<bool>) -> bool {
        self.requests.push(on);
        if self.silent {
            return true;
        }
        if self.refuse && on.is_some() {
            self.answers.push_back(Err(-22));
            return true;
        }
        if let Some(on) = on {
            self.on = on;
        }
        self.answers.push_back(Ok(self.on));
        true
    }
    fn answer(&mut self) -> Option<core::result::Result<bool, i32>> {
        self.answers.pop_front()
    }
}

struct Rig {
    c: Controller<Switched<Usb, Spic>>,
    now: u64,
}

impl Rig {
    fn new(usb: Usb, spic: Spic) -> Self {
        let backend = Switched::new(usb, Some(spic), BackendKind::UsbHci, 0)
            .with_discovery(DiscoveryConfig { names: true, ..DiscoveryConfig::new() });
        let mut r = Rig { c: Controller::new(backend), now: 0 };
        r.step(0);
        r
    }
    fn b(&mut self) -> &mut Switched<Usb, Spic> {
        self.c.backend()
    }
    fn usb(&mut self) -> &mut Usb {
        self.b().transport().unwrap()
    }
    fn spic(&mut self) -> &mut Spic {
        self.b().switch.as_mut().unwrap()
    }
    fn step(&mut self, ms: u64) {
        self.now += ms * MS;
        let now = self.now;
        self.b().poll(now);
    }
    /// Enough polls for start-up or a discovery to run through.
    fn settle(&mut self) {
        for _ in 0..10 {
            self.step(1);
        }
    }
    fn call(&mut self, request: Request) -> crate::Result<Reply> {
        let now = self.now;
        self.c.handle(Authority::Manage, request, now)
    }
    fn power(&mut self) -> Power {
        match self.call(Request::Status) {
            Ok(Reply::Status(s)) => s.power,
            other => panic!("{other:?}"),
        }
    }
    fn describe(&mut self) -> Description {
        match self.call(Request::Describe) {
            Ok(Reply::Describe(d)) => d,
            other => panic!("{other:?}"),
        }
    }
    fn notes(&mut self) -> Vec<Note> {
        self.b().notes()
    }
    /// The module comes onto the bus when the supply is on, as root port 2 does after a debounce.
    fn bus(&mut self) {
        let on = self.spic().on;
        let present = self.usb().present;
        if on && !present {
            self.usb().arrive();
        } else if !on && present {
            self.usb().leave();
        }
    }
}

fn ready_note(notes: &[Note]) -> bool {
    notes.iter().any(|n| matches!(n, Note::Host(crate::host::Notice::Ready(info)) if !info.le))
}

#[test]
fn off_at_boot_then_on_through_the_switch_and_off_again() {
    let mut r = Rig::new(Usb::default(), Spic::default());
    assert_eq!(r.spic().requests, [None]);
    assert_eq!(r.power(), Power::Off);
    assert_eq!(r.notes(), [Note::Supply(false)]);
    // Off: the switch is the one thing to do, and nothing else is accepted.
    let d = r.describe();
    assert_eq!((d.backend, d.readiness, d.operations, d.transports), (BackendKind::UsbHci, Readiness::Ready, operation::POWER, 0));
    assert!(matches!(r.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })), Err(Error::BadState)));
    assert!(!r.b().busy());

    // On: BTS1 1, the module arrives, the host starts it.
    assert!(matches!(r.call(Request::SetPower(true)), Ok(Reply::Status(_))));
    assert_eq!(r.spic().requests, [None, Some(true)]);
    assert_eq!(r.power(), Power::Unknown);
    r.step(1);
    assert_eq!(r.notes(), [Note::Supply(true)]);
    assert_eq!(r.power(), Power::Unknown);
    r.bus();
    r.settle();
    let notes = r.notes();
    assert_eq!(notes[0], Note::Present(true));
    assert!(ready_note(&notes), "{notes:?}");
    assert_eq!(r.usb().commands, [0x0C03, 0x1001, 0x1009, 0x1005, 0x1003]);
    assert_eq!(r.power(), Power::On);
    let d = r.describe();
    assert_eq!((d.operations, d.transports), (operation::DISCOVER | operation::POWER, transports::CLASSIC));
    // The controller's own address, which a BR/EDR peer knows this machine by.
    match r.call(Request::Status) {
        Ok(Reply::Status(s)) => assert_eq!(s.address, Some([0x66, 0x55, 0x44, 0x5B, 0x02, 0x00])),
        other => panic!("{other:?}"),
    }

    // Discovery: an inquiry, then the keyboard's name.
    let Ok(Reply::Discover(page)) = r.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
    r.settle();
    let Ok(Reply::Discover(page)) = r.call(Request::Discover(DiscoverRequest { generation: page.generation, cursor: 0 })) else {
        panic!()
    };
    assert_eq!(page.state, DiscoveryState::Complete);
    assert_eq!(page.entries.len(), 1);
    assert_eq!((page.entries[0].name.as_str(), page.entries[0].class), ("Keys", 0x002540));
    assert_eq!(page.entries[0].id.transport, Transport::Classic);
    assert_eq!(&r.usb().commands[5..], [0x0401, 0x0419]);
    r.notes();

    // Off: the host is dropped first, then BTS1 0; Off once the module has left.
    let sent = r.usb().commands.len();
    assert!(matches!(r.call(Request::SetPower(false)), Ok(Reply::Status(_))));
    assert_eq!(r.spic().requests, [None, Some(true), Some(false)]);
    assert_eq!(r.power(), Power::Unknown);
    r.step(1);
    assert_eq!(r.power(), Power::Unknown);
    r.bus();
    r.step(1);
    assert_eq!(r.power(), Power::Off);
    assert_eq!(r.notes(), [Note::Supply(false), Note::Present(false)]);
    assert_eq!((r.usb().commands.len(), r.usb().lost), (sent, 0));
    assert_eq!(r.describe().operations, operation::POWER);
    assert!(r.b().host().is_none());

    // On again: a second arrival, a second start-up from HCI_Reset.
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    r.bus();
    r.settle();
    assert!(ready_note(&r.notes()));
    assert_eq!(r.power(), Power::On);
    assert_eq!(&r.usb().commands[7..], [0x0C03, 0x1001, 0x1009, 0x1005, 0x1003]);
}

#[test]
fn a_controller_that_never_arrives_is_switched_off_again() {
    let mut r = Rig::new(Usb::default(), Spic::default());
    r.notes();
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    r.step(9999);
    assert_eq!(r.power(), Power::Unknown);
    assert_eq!(r.spic().requests, [None, Some(true)]);
    r.step(1);
    assert_eq!(r.notes(), [Note::Supply(true), Note::NoArrival]);
    assert_eq!(r.spic().requests, [None, Some(true), Some(false)]);
    r.step(1);
    assert_eq!(r.notes(), [Note::Supply(false)]);
    assert_eq!(r.power(), Power::Off);
    // Not tried again by itself.
    r.step(60_000);
    assert_eq!(r.spic().requests.len(), 3);
}

#[test]
fn a_controller_that_does_not_leave_is_reported_and_off_is_still_shown() {
    let mut r = Rig::new(Usb::default(), Spic::default());
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    r.bus();
    r.settle();
    assert_eq!(r.power(), Power::On);
    r.notes();
    r.call(Request::SetPower(false)).unwrap();
    // The supply is off but usbd still sees the device.
    r.step(1);
    r.step(4999);
    assert_eq!(r.power(), Power::Unknown);
    r.step(1);
    assert_eq!(r.notes(), [Note::Supply(false), Note::DidNotLeave]);
    assert_eq!(r.power(), Power::Off);
    // It leaving late changes nothing.
    r.usb().leave();
    r.step(1);
    assert_eq!(r.notes(), [Note::Present(false)]);
    assert_eq!(r.power(), Power::Off);
}

#[test]
fn a_controller_that_leaves_while_on_may_come_back() {
    let mut r = Rig::new(Usb::default(), Spic::default());
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    r.bus();
    r.settle();
    r.notes();
    r.usb().leave();
    r.step(1);
    assert_eq!(r.notes(), [Note::Present(false), Note::Lost]);
    assert_eq!(r.power(), Power::Unknown);
    assert!(r.b().host().is_none());
    r.step(3000);
    r.usb().arrive();
    r.settle();
    assert!(ready_note(&r.notes()));
    assert_eq!(r.power(), Power::On);
    assert_eq!(r.spic().requests, [None, Some(true)]);
}

#[test]
fn start_up_that_never_finishes_switches_off() {
    let mut r = Rig::new(Usb { mute: true, ..Default::default() }, Spic::default());
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    r.bus();
    r.step(1);
    // The host's own bound breaks it after a second, and it starts over; ten seconds bound it all.
    for _ in 0..100 {
        r.step(100);
    }
    let notes = r.notes();
    assert!(notes.contains(&Note::NoStart), "{notes:?}");
    assert_eq!(r.spic().requests, [None, Some(true), Some(false)]);
    r.bus();
    r.step(1);
    assert_eq!(r.power(), Power::Off);
}

#[test]
fn a_powered_module_at_start_is_brought_up() {
    let mut usb = Usb::default();
    usb.present = true;
    let mut r = Rig::new(usb, Spic { on: true, ..Default::default() });
    r.settle();
    let notes = r.notes();
    assert_eq!(notes[..2], [Note::Supply(true), Note::Present(true)]);
    assert!(ready_note(&notes));
    assert_eq!(r.power(), Power::On);
    assert_eq!(r.spic().requests, [None]);
}

#[test]
fn refusals_and_silence_from_the_switch_leave_it_off() {
    let mut r = Rig::new(Usb::default(), Spic { refuse: true, ..Default::default() });
    r.notes();
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    assert_eq!(r.notes(), [Note::SwitchFailed(Some(-22))]);
    assert_eq!(r.power(), Power::Off);
    r.step(10_000);
    assert_eq!(r.spic().requests.len(), 2);

    // The first question waits as long as the platform's firmware may take to come up.
    let mut r = Rig::new(Usb::default(), Spic { silent: true, ..Default::default() });
    assert_eq!(r.power(), Power::Unknown);
    r.step(ASK_NS / MS - 1);
    assert_eq!(r.notes(), []);
    r.step(1);
    assert_eq!(r.notes(), [Note::SwitchFailed(None)]);
    assert_eq!(r.power(), Power::Off);
    // A later request is bound as tightly as ever.
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    r.step(SWITCH_NS / MS);
    assert_eq!(r.notes(), [Note::SwitchFailed(None)]);
}

#[test]
fn a_switch_that_answers_late_at_start_is_heard_and_settings_waits_for_it() {
    let mut r = Rig::new(Usb::default(), Spic { silent: true, ..Default::default() });
    r.step(30_000);
    r.call(Request::SetPower(true)).unwrap();
    r.step(1);
    assert_eq!(r.spic().requests, [None]);
    r.spic().silent = false;
    r.spic().answers.push_back(Ok(false));
    r.step(1);
    assert_eq!(r.notes(), [Note::Supply(false)]);
    r.step(1);
    assert_eq!(r.spic().requests, [None, Some(true)]);
    r.bus();
    r.settle();
    assert!(ready_note(&r.notes()));
    assert_eq!(r.power(), Power::On);
}

#[test]
fn quick_changes_of_mind_end_in_the_last_one() {
    let mut r = Rig::new(Usb::default(), Spic::default());
    r.call(Request::SetPower(true)).unwrap();
    r.call(Request::SetPower(false)).unwrap();
    r.step(1);
    r.step(1);
    assert_eq!(r.spic().requests, [None, Some(true), Some(false)]);
    r.step(1);
    assert_eq!(r.power(), Power::Off);
}

#[test]
fn without_a_switch_the_controller_is_on_while_it_is_there() {
    let backend: Switched<Usb, Spic> = Switched::new(Usb::default(), None, BackendKind::UsbHci, 0);
    let mut c = Controller::new(backend);
    assert_eq!(c.backend().power(), Power::Off);
    assert_eq!(c.backend().description().readiness, Readiness::Unavailable);
    assert_eq!(c.backend().set_power(true, 0), Err(Error::Unavailable));
    c.backend().transport().unwrap().arrive();
    for t in 1..11 {
        c.backend().poll(t * MS);
    }
    assert_eq!(c.backend().power(), Power::On);
    let d = c.backend().description();
    assert_eq!((d.readiness, d.operations), (Readiness::Ready, operation::DISCOVER | operation::POWER));
    c.backend().transport().unwrap().leave();
    c.backend().poll(11 * MS);
    assert_eq!(c.backend().power(), Power::Unknown);
    c.backend().poll(10_010 * MS);
    assert_eq!(c.backend().power(), Power::Unknown);
    c.backend().poll(10_011 * MS);
    assert_eq!(c.backend().power(), Power::Off);
}
