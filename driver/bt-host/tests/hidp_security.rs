use bt_host::{
    Address,
    hidp::security::{Security, display_pin},
};

const PEER: Address = Address([1, 2, 3, 4, 5, 6]);
const OTHER: Address = Address([6, 5, 4, 3, 2, 1]);
fn fake_key() -> [u8; 16] {
    core::array::from_fn(|i| i as u8)
}

#[test]
fn key_is_provisional_until_correct_link_authenticates_and_encrypts() {
    let draw = display_pin(78).unwrap();
    let mut s = Security::pair(PEER, 37, draw, 1).unwrap();
    assert!(s.key_request(PEER).starts_with(&[0x0c, 4]));
    assert!(s.pin_request(OTHER).starts_with(&[0x0e, 4]));
    let reply = s.pin_request(PEER);
    assert!(reply.starts_with(&[0x0d, 4, 23]));
    assert_eq!(&reply[9..10], [6]); // padded to six ASCII decimal digits
    assert_eq!(&reply[10..16], format!("{draw:06}").as_bytes());
    assert!(s.pin_request(PEER).starts_with(&[0x0e, 4]));
    s.notification(PEER, 0, fake_key()).unwrap();
    assert!(s.new_key().is_none());
    assert!(s.authenticated(38, 0).unwrap().is_none());
    assert!(s.authenticated(37, 0).unwrap().unwrap().starts_with(&[0x13, 4]));
    s.encryption(38, 0, 1).unwrap();
    assert!(s.new_key().is_none());
    s.encryption(37, 0, 1).unwrap();
    assert!(s.new_key() == Some(fake_key()));
    assert!(s.encryption(37, 0, 0).is_err());
    assert!(!s.allowed());
    assert!(s.new_key().is_none());
}

#[test]
fn no_implicit_or_downgraded_bond() {
    assert!(display_pin(u32::MAX).is_none());
    assert!(Security::reconnect(PEER, 0, [0; 16], 0).is_err());
    let restored = || Security::reconnect(PEER, 8, fake_key(), 0).unwrap();
    let mut s = restored();
    assert!(s.pin_request(PEER).starts_with(&[0x0e, 4]));
    assert!(s.key_request(OTHER).starts_with(&[0x0c, 4]));
    assert!(s.authenticated(8, 0).is_err());
    let mut s = restored();
    assert!(s.key_request(PEER).starts_with(&[0x0b, 4]));
    assert!(s.encryption(8, 0, 1).is_err()); // no authentication
    let mut s = restored();
    s.key_request(PEER);
    assert!(s.authenticated(8, 5).is_err());
    assert!(s.authenticated(8, 0).is_err());
    let mut s = restored();
    s.key_request(PEER);
    s.authenticated(8, 0).unwrap();
    s.encryption(8, 0, 1).unwrap();
    assert!(s.allowed());
    assert!(s.new_key().is_none());
    let mut s = restored();
    assert!(s.tick(60_000).is_err());
    assert!(s.key_request(PEER).starts_with(&[0x0c, 4]));
}

#[test]
fn no_unit_debug_or_unrequested_combination_keys() {
    for ty in [1, 2, 3, 6] {
        let mut s = Security::pair(PEER, 0, 0, 0).unwrap();
        s.pin_request(PEER);
        assert!(s.notification(PEER, ty, fake_key()).is_err());
    }
    let mut s = Security::pair(PEER, 0, 0, 0).unwrap();
    assert!(s.notification(PEER, 0, fake_key()).is_err());
    let mut s = Security::pair(PEER, 0, 0, 0).unwrap();
    s.pin_request(PEER);
    assert!(s.notification(PEER, 0, [0; 16]).is_err());
}
