//! The Sony VAIO PCG-C1MSX's tables, as its Windows XP keeps them in HKLM\HARDWARE\ACPI (exported with
//! `vaio/xp.py acpi` on 2026-12-11; BIOS R0248E0). What the 32-bit kernel takes from them: the S5 sleep type and the
//! FADT's PM1 control, SMI command and reset register.

use acpi::fadt::Fadt;
use acpi::{s5_sleep_type, Gas, Sdt};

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
}

#[test]
fn soft_off() {
    // Name (_S5_, Package (0x04) { 0x05, 0x05, 0x00, 0x00 }): SLP_TYP 5 in PM1a and PM1b.
    assert_eq!(s5_sleep_type(&table("DSDT")), Some((5, 5)));
}
