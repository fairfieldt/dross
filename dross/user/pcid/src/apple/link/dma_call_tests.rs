use super::*;
use alloc::{rc::Rc, vec::Vec};
use core::cell::RefCell;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Authority,
    Allocate,
    MemoryInfo,
    Create,
    DomainInfo,
    Map,
    DropAuthority,
    DropMemory,
    DropDomain,
}
struct Token(Event, Rc<RefCell<Vec<Event>>>);
impl Drop for Token {
    fn drop(&mut self) {
        self.1.borrow_mut().push(self.0);
    }
}
struct Model {
    events: Rc<RefCell<Vec<Event>>>,
    fail: Option<Event>,
    bad_info: Option<Event>,
    domain_rights: u64,
}
impl Model {
    fn event(&mut self, event: Event) -> Result<(), Error> {
        self.events.borrow_mut().push(event);
        if self.fail == Some(event) {
            Err(Error::TimedOut)
        } else {
            Ok(())
        }
    }
    fn info(&mut self, event: Event, mut info: [u64; 6]) -> Result<[u64; 6], Error> {
        self.event(event)?;
        if self.bad_info == Some(event) {
            info[1] ^= 0x20;
        }
        Ok(info)
    }
}
impl Calls for Model {
    type Authority = Token;
    type Memory = Token;
    type Domain = Token;
    fn authority_info(&mut self, _: &Token) -> Result<[u64; 6], Error> {
        self.info(Event::Authority, [8, 0x33, 1, 7, 0, GROUP])
    }
    fn allocate(&mut self) -> Result<Token, Error> {
        self.event(Event::Allocate)?;
        Ok(Token(Event::DropMemory, self.events.clone()))
    }
    fn memory_info(&mut self, _: &Token) -> Result<[u64; 6], Error> {
        self.info(Event::MemoryInfo, [1, 255, GRANULE, 5, 0, 0])
    }
    fn create(&mut self, _: &Token) -> Result<Token, Error> {
        self.event(Event::Create)?;
        Ok(Token(Event::DropDomain, self.events.clone()))
    }
    fn domain_info(&mut self, _: &Token) -> Result<[u64; 6], Error> {
        self.info(Event::DomainInfo, [0, self.domain_rights, 0, 0, 0, 0])
    }
    fn map(&mut self, _: &Token, _: &Token) -> Result<(), Error> {
        self.event(Event::Map)
    }
}
fn caller(
    fail: Option<Event>,
    bad_info: Option<Event>,
) -> (Caller<Model>, Rc<RefCell<Vec<Event>>>) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let c = Caller::new(
        Token(Event::DropAuthority, events.clone()),
        Model {
            events: events.clone(),
            fail,
            bad_info,
            domain_rights: 0xb,
        },
    )
    .unwrap();
    (c, events)
}
#[test]
fn a_domain_may_also_carry_transfer_and_nothing_else() {
    // Kernel d7b8458a: the retained PCIe domain carries TRANSFER for a restart handoff.
    for (rights, ok) in [(0xb, true), (0xb | 0x10, true), (0xb | 0x10 | 0x4, false), (0x3, false)] {
        let (mut c, _) = caller(None, None);
        c.calls.domain_rights = rights;
        c.prepare().unwrap();
        assert_eq!(c.create().is_ok(), ok, "rights {rights:#x}");
    }
}
#[test]
fn exact_order_and_owned_custody_survive_success_and_accidental_rust_drop() {
    let (mut c, events) = caller(None, None);
    c.prepare().unwrap();
    c.create().unwrap();
    c.map().unwrap();
    assert_eq!(c.state(), State::Mapped);
    assert!(c.memory.is_some() && c.domain.is_some() && c.authority.is_some());
    drop(c);
    assert_eq!(
        *events.borrow(),
        [
            Event::Authority,
            Event::Allocate,
            Event::MemoryInfo,
            Event::Create,
            Event::DomainInfo,
            Event::Map
        ]
    );
}
#[test]
fn every_failure_and_bad_result_blocks_retry_and_later_operations() {
    for failed in [
        Event::Allocate,
        Event::MemoryInfo,
        Event::Create,
        Event::DomainInfo,
        Event::Map,
    ] {
        for bad in [false, true] {
            if bad && !matches!(failed, Event::MemoryInfo | Event::DomainInfo) {
                continue;
            }
            let (mut c, events) = caller(
                if bad { None } else { Some(failed) },
                if bad { Some(failed) } else { None },
            );
            let result = c.prepare().and_then(|_| c.create()).and_then(|_| c.map());
            assert!(result.is_err());
            let before = events.borrow().clone();
            assert!(c.prepare().is_err());
            assert!(c.create().is_err());
            assert!(c.map().is_err());
            assert_eq!(*events.borrow(), before);
            let retain = c.state.retain();
            drop(c);
            if retain {
                assert_eq!(*events.borrow(), before);
            } else {
                assert!(!events.borrow().contains(&Event::Create));
            }
        }
    }
}
#[test]
fn capability_kind_rights_scope_and_metadata_cannot_be_substituted() {
    let good = [8, 0x33, 1, 7, 0, GROUP];
    assert!(retained_map::authority(&good));
    for word in 0..6 {
        for value in [0, 1, 2, 5, 6, 8, 0xff, u64::MAX] {
            let mut bad = good;
            bad[word] = value;
            if bad != good {
                assert!(!retained_map::authority(&bad));
            }
        }
    }
    let events = Rc::new(RefCell::new(Vec::new()));
    assert!(
        Caller::new(
            Token(Event::DropAuthority, events.clone()),
            Model {
                events: events.clone(),
                fail: None,
                bad_info: Some(Event::Authority),
                domain_rights: 0xb,
            }
        )
        .is_err()
    );
    assert_eq!(*events.borrow(), [Event::Authority, Event::DropAuthority]);
}
#[test]
fn out_of_order_calls_never_allocate_create_or_map() {
    let (mut c, events) = caller(None, None);
    assert!(c.map().is_err());
    assert!(c.create().is_err());
    assert_eq!(*events.borrow(), [Event::Authority]);
    c.prepare().unwrap();
    assert!(c.prepare().is_err());
    assert!(c.map().is_err());
    c.create().unwrap();
    assert!(c.create().is_err());
    c.map().unwrap();
    assert!(c.map().is_err());
}
