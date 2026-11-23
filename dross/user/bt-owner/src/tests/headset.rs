//! The user-facing headset flow, against the fake controller: a discovery that offers the room's
//! classic headset, the choice of it, the pairing that follows, and every way the choice is refused.
//!
//! No key is known in advance and none comes from configuration: the address is the one the
//! discovery heard, and the bond is what the store holds (or what a pairing produced and the owner
//! confirmed it stored).

extern crate std;

use super::*;
use bt_host::hci::op;
use oscar_bluetooth_control::{
    DeviceId, DiscoveryState, Error, PairingState, Transport, flag,
    service::Backend,
};

/// Opcodes the controller heard, without the start-up's vendor commands.
fn heard(port: &FakePort) -> Vec<u16> {
    port.chip.commands().map(|(o, _, _)| o).filter(|&o| o != 0xFC00 && o != 0xFC48).collect()
}

fn headset_id() -> DeviceId {
    DeviceId { transport: Transport::Classic, address_type: 0, address: HEADSET }
}

/// A phone over the fake controller, with a discovery that offers classic devices.
fn open_phone<'a>(link: &'a mut Link<FakePort>) -> Phone<PhoneLink<&'a mut Link<FakePort>, fn(&mut [u8]) -> bool>> {
    fn entropy(_: &mut [u8]) -> bool {
        true
    }
    Phone::with_discovery(PhoneLink::new(link, entropy as fn(&mut [u8]) -> bool), user_discovery())
}

/// The owner's poll: the host, then the classic session, as the platform does.
fn poll(phone: &mut Phone<PhoneLink<&mut Link<FakePort>, fn(&mut [u8]) -> bool>>) {
    let now = phone.link().port().now_us();
    phone.poll(now * 1000);
    phone.headset_poll(now / 1000);
}

/// Polls until the controller is ready, then starts a discovery and polls it to its end.
fn discover(phone: &mut Phone<PhoneLink<&mut Link<FakePort>, fn(&mut [u8]) -> bool>>) {
    let mut t = 0;
    while phone.power() != Power::On {
        t = phone.link().port().now_us();
        poll(phone);
        phone.link().port().advance_to_us(t + 1000);
        if t > 3_000_000 {
            panic!("the host never came up");
        }
    }
    phone.start_discovery(t * 1000).expect("a discovery");
    let mut rounds = 0;
    loop {
        t = phone.link().port().now_us();
        poll(phone);
        phone.link().port().advance_to_us(t + 1000);
        rounds += 1;
        if phone.discovery().0 == DiscoveryState::Complete {
            break;
        }
        assert!(rounds < 20_000, "the discovery never finished: {:?}", phone.discovery().0);
    }
}

#[test]
fn a_discovery_offers_the_classic_headset_and_nothing_is_paired_before_the_choice() {
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    discover(&mut phone);
    let (state, devices) = phone.discovery();
    assert_eq!(state, DiscoveryState::Complete);
    let found = devices.iter().find(|d| d.id.transport == Transport::Classic).expect("the room's headset");
    assert_eq!(found.id.address, HEADSET);
    assert_eq!(found.class, 0x240404, "a wearable headset");
    // Found, not chosen: nothing is paired, nothing is paged, and the owner has no peer yet.
    assert_eq!(phone.pairing().state, PairingState::Idle);
    assert!(phone.devices().iter().all(|d| d.flags & flag::PAIRED == 0));
    assert!(!heard(phone.link().port()).iter().any(|o| [op::CREATE_CONNECTION, op::WRITE_SIMPLE_PAIRING_MODE].contains(o)));
    // A connection is offered only for a device this phone holds a bond for.
    assert_eq!(phone.connect(headset_id(), 0), Err(Error::Denied));
}

#[test]
fn only_a_discovered_device_may_be_paired() {
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    // Before any discovery, even the room's own headset is not this owner's to pair with.
    assert_eq!(phone.pair(headset_id(), 0), Err(Error::Denied));
    assert_eq!(phone.denied, 1, "and it is counted");
    // An address nobody heard is denied the same way.
    discover(&mut phone);
    let stranger = DeviceId { transport: Transport::Classic, address_type: 0, address: [0x11; 6] };
    assert_eq!(phone.pair(stranger, 0), Err(Error::Denied));
    // And one that was heard is the user's to choose: the pairing starts, with secure simple
    // pairing on and a page to that address.
    assert_eq!(phone.pair(headset_id(), 0), Ok(()));
    assert_eq!(phone.pairing().state, PairingState::InProgress);
    // No permanent discoverability: the owner never turns page scan or inquiry scan on.
    assert!(!heard(phone.link().port()).iter().any(|o| *o == op::WRITE_SCAN_ENABLE), "the owner stays undiscoverable");
    // The commands reach the controller as the owner is polled.
    for _ in 0..10 {
        let t = phone.link().port().now_us();
        poll(&mut phone);
        phone.link().port().advance_to_us(t + 1000);
    }
    let commands = heard(phone.link().port());
    assert!(commands.contains(&op::WRITE_SIMPLE_PAIRING_MODE), "pairing asked for: {commands:04x?}");
    assert!(commands.contains(&op::CREATE_CONNECTION), "the discovered device is paged: {commands:04x?}");
}

#[test]
fn a_bond_the_store_keeps_is_the_only_reason_to_page_at_power_on() {
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    // No store entry: the owner comes up with Bluetooth on and pages nobody.
    discover(&mut phone);
    assert!(!heard(phone.link().port()).iter().any(|o| *o == op::CREATE_CONNECTION));
    drop(phone);

    // With a bond from the store, the power-on pages that one device — and lists it as paired.
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    phone.set_bond(Some((HEADSET, [0x5A; 16])));
    let mut t = 0;
    while phone.power() != Power::On {
        t = phone.link().port().now_us();
        poll(&mut phone);
        phone.link().port().advance_to_us(t + 1000);
    }
    for _ in 0..50 {
        t = phone.link().port().now_us();
        poll(&mut phone);
        phone.link().port().advance_to_us(t + 1000);
    }
    assert!(heard(phone.link().port()).iter().any(|o| *o == op::CREATE_CONNECTION), "the bonded device is paged");
    let devices = phone.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].id, headset_id());
    assert_eq!(devices[0].flags & flag::PAIRED, flag::PAIRED);
    // A connection to it is the one this owner offers; one session runs at a time, so a second asks
    // for later rather than starting a second page.
    assert_eq!(phone.connect(headset_id(), 0), Err(Error::WouldBlock));
    assert!(phone.pairing().state == PairingState::InProgress || phone.pairing().state == PairingState::Paired);
}

#[test]
fn a_key_that_did_not_reach_the_store_is_not_a_bond() {
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    phone.set_bond(Some((HEADSET, [0x5A; 16])));
    // The owner could not save the key it was given.
    phone.bond_stored(false);
    // Nothing was pending, so nothing changes — the store's own record still stands.
    assert_eq!(phone.devices()[0].flags & flag::PAIRED, flag::PAIRED);
    assert_eq!(phone.pairing().state, PairingState::Paired);

    // With a key waiting for the store's answer, a failed save leaves nothing paired.
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    phone.bond_unconfirmed = true;
    phone.bond_stored(false);
    assert_eq!(phone.devices(), Vec::new(), "no bond, so no paired device");
    assert_eq!(phone.pairing().state, PairingState::Failed);
    assert!(phone.classic_lines().iter().any(|l| l.contains("could not be stored") || l.contains("nothing is paired")));
}

#[test]
fn a_forget_the_store_did_not_do_leaves_nothing_to_reconnect() {
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    phone.set_bond(Some((HEADSET, [0x5A; 16])));
    assert_eq!(phone.forget(headset_id()), Ok(()));
    assert!(phone.take_forget());
    // The owner could not remove the key: it must not claim the device is gone quietly, and must
    // not come back to it.
    phone.bond_dropped(false);
    assert_eq!(phone.devices(), Vec::new());
    assert_eq!(phone.pairing().state, PairingState::Failed);
    assert!(
        phone.classic_lines().iter().any(|l| l.contains("could not be removed")),
        "{:?}",
        phone.classic_lines()
    );
    // And the owner it was told about does not page it again in this run, even if something were to
    // hand the bond back.
    phone.headset_poll(0);
    assert!(!heard(phone.link().port()).iter().any(|o| *o == op::CREATE_CONNECTION));
}

#[test]
fn forgetting_drops_the_bond_and_the_owner_stops_paging() {
    let (mut link, _) = started(room);
    let mut phone = open_phone(&mut link);
    phone.set_bond(Some((HEADSET, [0x5A; 16])));
    assert_eq!(phone.forget(headset_id()), Ok(()));
    assert!(phone.take_forget(), "the owner is told to drop the stored key");
    assert_eq!(phone.devices(), Vec::new(), "forgotten: not a paired device");
    // And a connection is no longer offered.
    assert_eq!(phone.connect(headset_id(), 0), Err(Error::Denied));
}
