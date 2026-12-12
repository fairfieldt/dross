//! The Sony VAIO PCG-C1MSX's tables, as its Windows XP keeps them in HKLM\HARDWARE\ACPI (exported with
//! `vaio/xp.py acpi` on 2026-12-11; BIOS R0248E0). What the 32-bit kernel takes from them: the S5 sleep type and the
//! FADT's PM1 control, SMI command and reset register.

use acpi::fadt::Fadt;
use acpi::rtc::{self, Time};
use acpi::{s5_sleep_type, sleep_type, Gas, Sdt};

fn table(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/vaio-c1msx/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn checksums() {
    for name in ["DSDT", "FACP", "RSDT"] {
        let b = table(name);
        let t = Sdt::parse(&b).unwrap();
        assert_eq!(&t.header.signature, name.as_bytes());
        assert_eq!(&t.header.oem_id[..4], b"SONY");
        assert!(t.checksum_ok, "{name}");
    }
}

#[test]
fn fadt() {
    let b = table("FACP");
    // Revision 2 and 132 bytes: the reset register, but no 64-bit addresses.
    assert_eq!(b.len(), 132);
    let f = Fadt::parse(&Sdt::parse(&b).unwrap()).unwrap();
    assert_eq!(f.dsdt, 0x06ef_86b1);
    assert_eq!(f.sci_irq, 9);
    assert_eq!((f.pm1a_event, f.pm1a_control, f.pm1b_control, f.pm_timer), (0x8000, 0x8086, 0, 0x8008));
    // ACPI mode is asked for at port 0xb1 with 0xf0.
    assert_eq!((f.smi_command, f.acpi_enable), (0xb1, 0xf0));
    // Restart through the keyboard controller's reset line.
    assert_eq!(f.reset, Some((Gas { space: Gas::IO, bit_width: 8, bit_offset: 0, access_size: 0, address: 0x64 }, 0xfe)));
    // PM1 status at 0x8000 and enable at 0x8002.
    assert_eq!(f.pm1_event_length, 4);
    // The clock's alarm wakes the machine from S4, and it has a day-of-month alarm: register D's bits 0-5, where the
    // BIOS leaves 13 (vaio/HARDWARE.md, "Restarts").
    assert_ne!(f.flags & Fadt::RTC_S4, 0);
    assert_eq!((f.day_alarm, f.month_alarm), (0x0d, 0));
}

#[test]
fn soft_off() {
    // Name (_S5_, Package (0x04) { 0x05, 0x05, 0x00, 0x00 }): SLP_TYP 5 in PM1a and PM1b.
    assert_eq!(s5_sleep_type(&table("DSDT")), Some((5, 5)));
    // Name (_S4_, Package (0x04) { 0x04, 0x04, 0x00, 0x00 }): the cycle's switch-off (`end=cycle`).
    assert_eq!(sleep_type(&table("DSDT"), b"_S4_"), Some((4, 4)));
}

#[test]
fn alarm() {
    let t = |second, minute, hour, day, month| Time { second, minute, hour, day, month };
    // The VAIO's clock: BCD, 24-hour (register B 0x02).
    assert_eq!(rtc::alarm(t(0x21, 0x12, 0x23, 0x01, 0x01), 0x02, 10), t(0x31, 0x12, 0x23, 0x01, 0x01));
    assert_eq!(rtc::alarm(t(0x55, 0x59, 0x23, 0x01, 0x01), 0x02, 10), t(0x05, 0x00, 0x00, 0, 0));
    assert_eq!(rtc::alarm(t(0x55, 0x59, 0x09, 0x31, 0x12), 0x02, 10), t(0x05, 0x00, 0x10, 0x31, 0x12));
    // 12-hour BCD: 12:59:55 PM is 0x92, then 1 PM; 11:59:55 AM is 12 PM; 11:59:55 PM is past midnight, 12 AM.
    assert_eq!(rtc::alarm(t(0x55, 0x59, 0x92, 7, 3), 0, 10), t(0x05, 0x00, 0x81, 7, 3));
    assert_eq!(rtc::alarm(t(0x55, 0x59, 0x11, 7, 3), 0, 10), t(0x05, 0x00, 0x92, 7, 3));
    assert_eq!(rtc::alarm(t(0x55, 0x59, 0x91, 7, 3), 0, 10), t(0x05, 0x00, 0x12, 0, 0));
    // Binary, 24-hour.
    assert_eq!(rtc::alarm(t(50, 30, 22, 13, 6), rtc::BINARY | rtc::HOURS_24, 10), t(0, 31, 22, 13, 6));
}
