use bt_host::hidp::{
    Device, Input,
    channels::{Channels, SIGNAL},
};
fn sig(c: &mut Channels, code: u8, id: u8, words: &[u16]) {
    let mut s = vec![code, id, 2 * words.len() as u8, 0];
    for w in words {
        s.extend(w.to_le_bytes())
    }
    c.receive(SIGNAL, &s, 10).unwrap();
}
fn pop(c: &mut Channels, code: u8, cid: u16) -> u8 {
    let (s, p) = c.take().unwrap();
    assert_eq!(s, SIGNAL);
    assert_eq!(p[0], code);
    assert_eq!(&p[4..6], cid.to_le_bytes());
    p[1]
}
fn configure(c: &mut Channels, peer: u16, local: u16) {
    let id = pop(c, 4, peer);
    sig(c, 5, id + 10, &[local, 0, 0]); // unrelated response doesn't complete our request
    sig(c, 4, 87, &[local, 0]);
    assert_eq!(pop(c, 5, peer), 87);
    assert!(c.take().is_none());
    sig(c, 5, id, &[local, 0, 0]);
}

#[test]
fn both_directions_use_distinct_cids_and_both_configurations() {
    for incoming in [false, true] {
        let mut c = Channels::new(Device::Keyboard, incoming, 0);
        for (psm, peer, local) in [(17, 0x81, 0x40), (19, 0x90, 0x41)] {
            if incoming {
                sig(&mut c, 2, 43, &[psm, peer]);
                assert_eq!(pop(&mut c, 3, local), 43);
            } else {
                let id = pop(&mut c, 2, psm);
                sig(&mut c, 3, id, &[0, local, 1, 0]);
                assert!(c.take().is_none());
                sig(&mut c, 3, id, &[peer, local, 0, 0]);
            }
            configure(&mut c, peer, local);
        }
        assert_eq!(c.take().unwrap(), (0x81, vec![0x70]));
        assert!(!c.ready());
        let report = [0xa1, 1, 0, 0, 4, 0, 0, 0, 0, 0];
        assert!(c.receive(0x41, &report, 13).unwrap().is_none());
        c.receive(0x40, &[0], 14).unwrap();
        assert!(c.ready());
        assert!(matches!(c.receive(0x41, &report, 15), Ok(Some(Input::Keyboard(_)))));
        assert!(c.receive(0x90, &report, 15).unwrap().is_none());
        c.receive(0x41, &[0x15], 16).unwrap();
        assert!(!c.unplugged());
        assert!(c.receive(0x40, &[0x15], 16).is_err());
        assert!(c.unplugged());
    }
}

#[test]
fn no_early_interrupt_or_unbounded_negotiation() {
    let mut c = Channels::new(Device::Mouse, true, 0);
    sig(&mut c, 2, 1, &[19, 0x91]);
    let (_, p) = c.take().unwrap();
    assert_eq!(&p[4..], &[0, 0, 0x91, 0, 4, 0, 0, 0]);
    sig(&mut c, 2, 2, &[3, 0x72]);
    let (_, p) = c.take().unwrap();
    assert_eq!(p[8], 2);
    sig(&mut c, 2, 3, &[17, 0x80]);
    pop(&mut c, 3, 0x40);
    pop(&mut c, 4, 0x80);
    assert!(c.receive(SIGNAL, &[4, 4, 7, 0, 0x40, 0, 0, 0, 1, 2, 9], 20).is_err());
    assert!(c.tick(15000).is_err());
}
