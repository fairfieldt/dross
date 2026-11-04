use acpi::wdat::*;

const DECK: &[u8] = include_bytes!("steamdeck-lcd/WDAT");

#[test]
fn deck_arm_and_preserve() {
    let w = Wdat::parse(DECK).unwrap();
    assert_eq!((w.period_ms, w.min_count, w.max_count), (1000, 2, 1023));
    assert_eq!(w.validate_arm(120), Ok(120));
    let start = w.instructions(SET_RUNNING).next().unwrap();
    assert_eq!(start.register.address, 0xfeb0_0000);
    assert_eq!(start.write_value(0x54, 120), 0x55);
    let stop = w.instructions(SET_STOPPED).next().unwrap();
    assert_eq!(stop.write_value(0x55, 120), 0x54);
    let count = w.instructions(SET_COUNTDOWN).next().unwrap();
    assert_eq!(count.register.address, 0xfeb0_0004);
    assert_eq!(count.write_value(0xabc0_0000, 120), 0xabc0_0078);
    assert!(w.validate_arm(0).is_err());
    assert!(w.validate_arm(1024).is_err());
}

#[test]
fn rejects_truncated_corrupt_and_unsupported_tables() {
    for len in 0..DECK.len() {
        assert!(Wdat::parse(&DECK[..len]).is_err());
    }
    let mut bytes = DECK.to_vec();
    bytes[80] ^= 1;
    assert!(Wdat::parse(&bytes).is_err());
    // A valid checksum does not make an unsupported register access safe.
    bytes.copy_from_slice(DECK);
    bytes[68 + 4] = 2; // PCI configuration space, not memory or I/O.
    bytes[9] = 0;
    bytes[9] = 0u8.wrapping_sub(bytes.iter().fold(0u8, |a, x| a.wrapping_add(*x)));
    assert_eq!(
        Wdat::parse(&bytes).unwrap().validate_arm(120),
        Err(WdatError::Unsupported)
    );
}
