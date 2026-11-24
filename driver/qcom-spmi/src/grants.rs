// SPDX-License-Identifier: GPL-2.0-only
//! The stock SDM845 SPMI blocks and the scope delegated to spmid. Kernel boot and the owner use the same extents.

pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const TRANSFER: u8 = 4;
pub const DUPLICATE: u8 = 8;
pub const MAP: u8 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Mmio { base: u64, len: u64 },
    Irq { intid: u64 },
    PinPage { pin: u8, page: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Row {
    pub name: &'static str,
    pub kind: Kind,
    pub rights: u8,
}

const SHARE: u8 = TRANSFER | DUPLICATE;
const RO: u8 = READ | MAP | SHARE;
const RW: u8 = RO | WRITE;

/// Full stock block extents reserved against generic physical grants, in DT reg-names order.
pub const BLOCKS: [(u64, u64); 5] = [
    (0x0c44_0000, 0x1100),
    (0x0c60_0000, 0x200_0000),
    (0x0e60_0000, 0x10_0000),
    (0x0e70_0000, 0xa_0000),
    (0x0c40_a000, 0x2_6000),
];

pub const OWNER_PROPERTY: &str = "dross,spmi-owner";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootOwnership {
    LegacyReset,
    Spmid,
    Blocked,
}

/// Version 1, inventory 1: the SDM845 EE 0 arbiter and its fixed GIC interrupt.
/// A missing record is the compatibility route used by ownerless diagnostics.
pub fn boot_ownership<'a>(mut profiles: impl Iterator<Item = &'a [u8]>) -> BootOwnership {
    match (profiles.next(), profiles.next()) {
        (None, None) => BootOwnership::LegacyReset,
        (Some([0, 0, 0, 1, 0, 0, 0, 1]), None) => BootOwnership::Spmid,
        _ => BootOwnership::Blocked,
    }
}

pub const SPMI_INTID: u64 = 513;
pub const OWNER: [Row; 6] = [
    Row { name: "resource/qcom-spmi-core", kind: Kind::Mmio { base: BLOCKS[0].0, len: 0x2000 }, rights: RO },
    Row { name: "resource/qcom-spmi-channels", kind: Kind::Mmio { base: BLOCKS[1].0, len: BLOCKS[1].1 }, rights: RW },
    Row { name: "resource/qcom-spmi-observer", kind: Kind::Mmio { base: BLOCKS[2].0, len: 0x10000 }, rights: RW },
    Row { name: "resource/qcom-spmi-intr", kind: Kind::Mmio { base: BLOCKS[3].0, len: 0x1000 }, rights: RO },
    Row { name: "resource/qcom-spmi-config", kind: Kind::Mmio { base: BLOCKS[4].0, len: 0x1000 }, rights: RO },
    Row { name: "resource/qcom-spmi-irq", kind: Kind::Irq { intid: SPMI_INTID }, rights: WRITE | SHARE },
];

pub const GRANTS: [Row; 5] = [
    Row { name: "resource/qcom-tlmm-irq", kind: Kind::Irq { intid: 240 }, rights: WRITE | SHARE },
    Row { name: "hardware/qcom-tlmm-gpio24", kind: Kind::PinPage { pin: 24, page: 0x03D1_8000 }, rights: RW },
    Row { name: "hardware/qcom-tlmm-gpio52", kind: Kind::PinPage { pin: 52, page: 0x0393_4000 }, rights: RW },
    Row { name: "hardware/qcom-tlmm-gpio124", kind: Kind::PinPage { pin: 124, page: 0x0357_C000 }, rights: RW },
    Row { name: "hardware/qcom-tlmm-gpio126", kind: Kind::PinPage { pin: 126, page: 0x0357_E000 }, rights: RW },
];
