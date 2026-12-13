use bt_host::{
    Address,
    hci::{self, PacketType as T},
    hidp::{
        Device, Input,
        session::{Credential, Session},
    },
    l2cap,
};
const PEER: Address = Address([1, 2, 3, 4, 5, 6]);
fn evt(s: &mut Session, kind: u8, p: &[u8]) {
    let mut event = vec![kind, p.len() as u8];
    event.extend(p);
    s.receive(T::Event, &event, 0).unwrap();
}
fn sent(s: &mut Session, op: u16, status: bool) {
    let bytes = s.command(0).unwrap();
    assert!(bytes.starts_with(&op.to_le_bytes()));
    assert!(s.command(0).is_none());
    let [a, b] = op.to_le_bytes();
    if status {
        evt(s, 15, &[0, 1, a, b]);
    } else {
        evt(s, 14, &[1, a, b, 0]);
    }
}
fn packet(cid: u16, sdu: &[u8]) -> Vec<u8> {
    l2cap::fragment(0x22, cid, sdu, 128).pop().unwrap()
}
fn signal(s: &mut Session, code: u8, id: u8, words: &[u16]) {
    let mut data = vec![code, id, (2 * words.len()) as u8, 0];
    for w in words {
        data.extend(w.to_le_bytes());
    }
    s.receive(T::Acl, &packet(1, &data), 0).unwrap();
}
fn take(s: &mut Session, code: u8) -> u8 {
    let p = s.acl().unwrap();
    assert_eq!(p[1] >> 4, 2);
    assert_eq!(p[8], code);
    assert!(s.acl().is_none()); // one ACL packet per credit
    evt(s, 0x13, &[1, 0x22, 0, 1, 0]);
    p[9]
}
#[test]
fn user_selected_keyboard_end_to_end_and_encryption_loss() {
    let mut s = Session::start(PEER, Device::Keyboard, Credential::Display(77), false, 64, 1, 0).unwrap();
    sent(&mut s, 0x0405, true);
    assert!(s.acl().is_none());
    let mut result = vec![0, 0x22, 0];
    result.extend(PEER.0);
    result.extend([1, 0]);
    evt(&mut s, 3, &result);
    sent(&mut s, 0x0411, true);
    evt(&mut s, 0x17, &PEER.0);
    sent(&mut s, 0x040c, false);
    evt(&mut s, 0x16, &PEER.0);
    sent(&mut s, 0x040d, false);
    let mut key = PEER.0.to_vec();
    key.extend(1..=16);
    key.push(0);
    evt(&mut s, 0x18, &key);
    evt(&mut s, 6, &[0, 0x22, 0]);
    sent(&mut s, 0x0413, true);
    let record = packet(0x41, &[0xa1, 1, 0, 0, 4, 0, 0, 0, 0, 0]);
    assert!(s.receive(T::Acl, &record, 0).unwrap().is_none());
    assert!(s.acl().is_none());
    assert!(s.new_key().is_none());
    evt(&mut s, 8, &[0, 0x22, 0, 1]);
    for (peer, local) in [(0x81, 0x40), (0x90, 0x41)] {
        let id = take(&mut s, 2);
        signal(&mut s, 3, id, &[peer, local, 0, 0]);
        let cfg = take(&mut s, 4);
        signal(&mut s, 4, 22, &[local, 0]);
        take(&mut s, 5);
        signal(&mut s, 5, cfg, &[local, 0, 0]);
    }
    let set = s.acl().unwrap();
    assert_eq!(&set[6..], &[0x81, 0, 0x70]);
    assert!(s.new_key().is_none());
    s.receive(T::Acl, &packet(0x40, &[0]), 0).unwrap();
    assert!(s.ready());
    assert!(s.new_key().is_some());
    assert!(matches!(s.receive(T::Acl, &record, 0), Ok(Some(Input::Keyboard(_)))));
    assert!(s.receive(T::Event, &[8, 4, 0, 0x22, 0, 0], 0).is_err());
}
#[test]
fn cannot_page_in_to_pair_and_controller_must_answer() {
    assert!(Session::start(PEER, Device::Mouse, Credential::Display(0), true, 192, 8, 0).is_err());
    let mut s = Session::start(PEER, Device::Keyboard, Credential::Display(77), false, 192, 8, 0).unwrap();
    assert!(s.command(0).is_some());
    assert!(s.tick(5000).is_err());
    let _ = hci::PACKET_TYPE_ACL;
}
