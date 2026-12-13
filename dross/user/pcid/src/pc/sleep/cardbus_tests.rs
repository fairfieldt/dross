use super::*;

fn live() -> (Space, Vec<Expected>) {
    let (mut c, e) = sony();
    c.set(RICOH, 4, 0x0210_0007);
    (c, e)
}

#[test]
fn check_is_read_only_and_park_alone_inhibits_never_reenables() {
    for wake in [false, true] {
        let (mut c, e) = live();
        Snapshot::read(&mut c, &e, true)
            .unwrap()
            .valid_routes(&e)
            .unwrap();
        assert!(c.writes.is_empty());
        let parked = Snapshot::park(&mut c, &e).unwrap();
        assert_eq!(c.read32(RICOH, 4), 0x0210_0003);
        parked.restore(&mut c, &e, wake).unwrap();
        Snapshot::park(&mut c, &e).unwrap();
        assert_eq!(c.writes, [(RICOH, 4, 2, 3)]);
    }
}

#[test]
fn a_secondary_scan_is_not_a_socket_check() {
    let (initial, e) = live();
    for bit in 0..32 {
        let mut c = initial.clone();
        c.socket.as_mut().unwrap().state ^= 1 << bit;
        assert!(
            Snapshot::park(&mut c, &e).is_err(),
            "present state bit {bit}"
        );
        assert!(c.writes.is_empty());
    }
    for field in 0..9 {
        let mut c = initial.clone();
        let s = c.socket.as_mut().unwrap();
        match field {
            0 => s.exca_status = 0x40, // still powered
            1 => s.exca_status = 4,    // partial insertion
            2 => s.control = 0x30,     // Vcc requested, not yet active
            3 => s.exca_power = 0x20,  // insertion could apply power
            4 => s.event = 4,          // empty now, but an edge latched
            5 => s.mask = 6,           // change interrupt armed
            6 => s.exca_irq_mask = 8,
            7 => s.exca_detect = 0x10,
            _ => c.socket = None,
        }
        assert!(Snapshot::read(&mut c, &e, true).is_err());
        assert!(Snapshot::park(&mut c, &e).is_err());
        assert!(c.writes.is_empty());
    }
}

#[test]
fn validate_identity_capability_decode_dma_routes_and_children_before_write() {
    let (initial, e) = live();
    for (b, off, v) in [
        (RICOH, 8, 0x06070001),
        (RICOH, 0xc, 0),
        (RICOH, 0x40, 0xffff_ffff),
        (RICOH, 0x10, 0),
        (RICOH, 0x10, 0x07000000),
        (RICOH, 0x10, 0xe8000001),
        (RICOH, 0x10, 0xe8118000), // a *different* plausible BAR
        (RICOH, 0x14, 0x40),
        (RICOH, 0xdc, 0x4001),
        (RICOH, 0xe0, 3),
        (RICOH, 0xe0, 0x100),
        (RICOH, 0xe0, 0x8000),
        (RICOH, 4, 7),
        (RICOH, 4, 0x0210_0005),
        (RICOH, 0x80, 1 << 18),
        (RICOH, 0x90, 1),
        (RICOH, 0x18, 1),
        (RICOH, 0x18, 0x00010200),
        (1 << 8 | 7, 0, 0xabcd1234),
        (ISA, 0x48, 0),
        (USB, 4, 6),
    ] {
        let mut c = initial.clone();
        c.set(b, off, v);
        assert!(Snapshot::park(&mut c, &e).is_err(), "{b:x} {off:x}={v:x}");
        assert!(c.writes.is_empty());
    }
    for owned in [true, false] {
        let mut c = initial.clone();
        let mut e = e.clone();
        e.last_mut().unwrap().opened = owned;
        e.last_mut().unwrap().bound = Some(0x109);
        assert!(Snapshot::park(&mut c, &e).is_err());
        assert!(c.writes.is_empty());
    }
}

#[test]
fn racing_edge_stuck_bme_or_wake_change_fails_closed() {
    for stuck in [false, true] {
        let (mut c, e) = live();
        if stuck {
            c.stuck = Some((RICOH, 4));
        } else {
            c.event_on_inhibit = true;
        }
        assert!(Snapshot::park(&mut c, &e).is_err());
        assert_eq!(c.writes, [(RICOH, 4, 2, 3)]); // no W1C, no rollback to BME=1
    }
    for wake in [true, false] {
        for bme in [true, false] {
            let (mut c, e) = live();
            let state = Snapshot::park(&mut c, &e).unwrap();
            if bme {
                c.set(RICOH, 4, 0x0210_0007);
            } else {
                c.socket.as_mut().unwrap().event = 6;
            } // insertion/removal while parked
            assert!(state.restore(&mut c, &e, wake).is_err());
            assert_eq!(c.writes, [(RICOH, 4, 2, 3)]);
        }
    }
}
