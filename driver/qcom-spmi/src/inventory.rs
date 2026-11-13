// SPDX-License-Identifier: GPL-2.0-only
//! The fixed read table of the PMIC inventory, and the packing of its answers. Kept here, away from the kernel
//! adapter, so host tests cover exactly what the kernel enforces. Registers: plan buttons-vibration-led.md
//! sections 4 and 11 (R11 `qpnp-power-on.c`, `leds-qpnp-haptics.c`; Linux v6.12 `pinctrl-spmi-gpio.c`,
//! `leds-qcom-lpg.c`), and the battery rows from driver/pmi8998-battery (plan battery-charging.md).
use crate::{Entry, Error};

/// Readable ranges: (grant name, slave, first address, length). A flat address is `slave << 16 | address`.
pub const READ_GRANTS: [(&str, u8, u16, u16); 8] = [
    // PM8998 PON: type, status, reset configuration and reason registers, read only.
    ("qcom-pmic-pon-read", 0, 0x0800, 0x100),
    // PM8998 GPIO5 and GPIO6 (volume down, volume up).
    ("qcom-pmic-keys-read", 0, 0xc400, 0x200),
    // PMI8998 haptics.
    ("qcom-pmic-haptics-read", 3, 0xc000, 0x100),
    // PMI8998 LPG channels 3 to 5 (blue, green, red).
    ("qcom-pmic-lpg-read", 3, 0xb300, 0x300),
    // PMI8998 TRILED.
    ("qcom-pmic-triled-read", 3, 0xd000, 0x100),
    // PMI8998 REVID, SMB2 charger (CHGR, OTG, BATIF, USBIN, DCIN, Qnovo, MISC) and fuel gauge (BATT_SOC, BATT_INFO);
    // the battery reads are driver/pmi8998-battery's READS, read only (plan battery-charging.md section 11.2).
    ("qcom-pmic-revid-read", 2, 0x0100, 0x100),
    ("qcom-pmic-charger-read", 2, 0x1000, 0x700),
    ("qcom-pmic-fg-read", 2, 0x4000, 0x200),
];

pub const fn flat(slave: u8, address: u16) -> u64 {
    (slave as u64) << 16 | address as u64
}

/// First flat address of the 256-register page of a PPID.
pub const fn page_of_ppid(ppid: u16) -> u64 {
    ((ppid as u64) >> 8) << 16 | (ppid as u64 & 0xff) << 8
}

/// Whether `bytes` at `flat_address` lie inside one row of `READ_GRANTS`.
pub fn read_allowed(flat_address: u64, bytes: u64) -> bool {
    READ_GRANTS.iter().any(|&(_, slave, first, length)| {
        let base = flat(slave, first);
        flat_address >= base && flat_address.checked_add(bytes).is_some_and(|end| end <= base + length as u64)
    })
}

/// `pmic::PERIPHERAL` result: bits 0..9 APID, 10..12 write owner, 13 interrupt-owner flag, 14 chosen channel,
/// 16..25 channels mapped to the PPID.
pub fn pack_peripheral(apid: u16, entry: Entry, chosen: bool, count: usize) -> u64 {
    apid as u64 | (entry.write_owner as u64) << 10 | (entry.irq_owner as u64) << 13 | (chosen as u64) << 14 | (count as u64 & 0x3ff) << 16
}

/// Kind and status recorded for `pmic::LAST_FAILURE_OP`.
pub fn failure_code(error: Error) -> (u64, u32) {
    match error {
        Error::Denied(s) => (1, s),
        Error::Failed(s) => (2, s),
        Error::Dropped(s) => (3, s),
        Error::Timeout(s) => (4, s),
        Error::NoPeripheral => (5, 0),
        Error::NotOwner => (6, 0),
        Error::Forbidden => (7, 0),
        Error::Invalid => (8, 0),
        Error::UnsupportedVersion(v) => (9, v),
    }
}
