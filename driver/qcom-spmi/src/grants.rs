// SPDX-License-Identifier: GPL-2.0-only
//! Every capability the kernel publishes for PMIC reads, PMIC controls, their interrupt lines and the slider and
//! hall pin pages, in one table. The kernel builds its bootstrap description and handles from this table, and the
//! image builders and host tests read the same names, so a name in an `init.conf` line cannot lack a grant.
//!
//! Every row must be duplicable and transferable: init hands a program its handles with `dup`, and a handle without
//! the duplicate right is refused ("no free end of channel ... and no handle of that name", irq-quiet-1 and led-1).
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const TRANSFER: u8 = 4;
pub const DUPLICATE: u8 = 8;
pub const MAP: u8 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// `PmicRead` resource over a flat range: `slave << 16 | first`, `len` registers.
    PmicRead { slave: u8, first: u16, len: u16 },
    /// `PmicControl` resource, base = profile.
    Control { profile: u64 },
    /// `Irq` resource for one GIC interrupt (INTID).
    Irq { intid: u64 },
    /// One TLMM pin page, mapped by the pin's one owner, who writes its interrupt registers (`qcom_tlmm::arm`).
    PinPage { pin: u8, page: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Row {
    /// Name in the platform bootstrap message and in `init.conf` (`@NAME=NAME`).
    pub name: &'static str,
    pub kind: Kind,
    pub rights: u8,
}

const PMIC_READ: u8 = READ | TRANSFER | DUPLICATE;
const CONTROL: u8 = WRITE | TRANSFER | DUPLICATE;
const PAGE: u8 = READ | WRITE | MAP | TRANSFER | DUPLICATE;

pub const GRANTS: [Row; 16] = [
    Row { name: "resource/qcom-pmic-pon-read", kind: Kind::PmicRead { slave: 0, first: 0x0800, len: 0x100 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-keys-read", kind: Kind::PmicRead { slave: 0, first: 0xc400, len: 0x200 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-haptics-read", kind: Kind::PmicRead { slave: 3, first: 0xc000, len: 0x100 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-lpg-read", kind: Kind::PmicRead { slave: 3, first: 0xb300, len: 0x300 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-triled-read", kind: Kind::PmicRead { slave: 3, first: 0xd000, len: 0x100 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-revid-read", kind: Kind::PmicRead { slave: 2, first: 0x0100, len: 0x100 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-charger-read", kind: Kind::PmicRead { slave: 2, first: 0x1000, len: 0x700 }, rights: PMIC_READ },
    Row { name: "resource/qcom-pmic-fg-read", kind: Kind::PmicRead { slave: 2, first: 0x4000, len: 0x200 }, rights: PMIC_READ },
    Row { name: "resource/qcom-keys-irq-control", kind: Kind::Control { profile: 1 }, rights: CONTROL },
    Row { name: "resource/qcom-vibra-control", kind: Kind::Control { profile: 2 }, rights: CONTROL },
    Row { name: "resource/qcom-spmi-irq", kind: Kind::Irq { intid: 513 }, rights: CONTROL },
    Row { name: "resource/qcom-tlmm-irq", kind: Kind::Irq { intid: 240 }, rights: CONTROL },
    Row { name: "hardware/qcom-tlmm-gpio24", kind: Kind::PinPage { pin: 24, page: 0x03D1_8000 }, rights: PAGE },
    Row { name: "hardware/qcom-tlmm-gpio52", kind: Kind::PinPage { pin: 52, page: 0x0393_4000 }, rights: PAGE },
    Row { name: "hardware/qcom-tlmm-gpio124", kind: Kind::PinPage { pin: 124, page: 0x0357_C000 }, rights: PAGE },
    Row { name: "hardware/qcom-tlmm-gpio126", kind: Kind::PinPage { pin: 126, page: 0x0357_E000 }, rights: PAGE },
];

/// The row for a name.
pub fn find(name: &str) -> Option<&'static Row> {
    GRANTS.iter().find(|r| r.name == name)
}
