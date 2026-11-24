// SPDX-License-Identifier: GPL-2.0-only
use crate::grants::*;
use std::collections::HashSet;

#[test]
fn every_grant_can_be_duplicated_and_transferred_by_init() {
    let mut names = HashSet::new();
    for row in OWNER.iter().chain(&GRANTS) {
        assert!(names.insert(row.name), "{}", row.name);
        assert_eq!(row.rights & (DUPLICATE | TRANSFER), DUPLICATE | TRANSFER, "{}", row.name);
    }
}

#[test]
fn owner_windows_fit_the_stock_blocks_and_config_and_status_are_read_only() {
    let mut mmio = OWNER.iter().filter_map(|row| match row.kind {
        Kind::Mmio { base, len } => Some((base, len, row.rights)),
        _ => None,
    });
    for (i, (base, len)) in BLOCKS.into_iter().enumerate() {
        let (granted, size, rights) = mmio.next().unwrap();
        assert_eq!(granted, base);
        assert!(size > 0 && size <= len.next_multiple_of(4096));
        assert_eq!(rights & (READ | MAP), READ | MAP);
        assert_eq!(rights & WRITE != 0, matches!(i, 1 | 2));
    }
    assert!(mmio.next().is_none());
    assert_eq!(OWNER[5].kind, Kind::Irq { intid: 481 + 32 });
}

#[test]
fn the_buttons_grants_cover_only_tlmm() {
    for row in GRANTS {
        match row.kind {
            Kind::Irq { intid } => assert_eq!(intid, qcom_tlmm::SUMMARY_INTID as u64),
            Kind::PinPage { pin, page } => {
                assert_eq!(qcom_tlmm::address(pin, qcom_tlmm::CTL), Ok(page), "{}", row.name)
            }
            Kind::Mmio { .. } => panic!("buttons received an arbiter window"),
        }
    }
}

#[test]
fn the_typed_request_selects_one_boot_owner() {
    let valid: &[u8] = &[0, 0, 0, 1, 0, 0, 0, 1];
    assert_eq!(boot_ownership(core::iter::empty()), BootOwnership::LegacyReset);
    assert_eq!(boot_ownership(core::iter::once(valid)), BootOwnership::Spmid);
    assert_eq!(boot_ownership([valid, valid].into_iter()), BootOwnership::Blocked);
    for malformed in [
        &[][..],
        &valid[..7],
        &[0, 0, 0, 2, 0, 0, 0, 1],
        &[0, 0, 0, 1, 0, 0, 0, 0],
        &[0, 0, 0, 1, 0, 0, 0, 2],
        &[0, 0, 0, 1, 0, 0, 0, 1, 0],
    ] {
        assert_eq!(boot_ownership(core::iter::once(malformed)), BootOwnership::Blocked);
        assert_eq!(boot_ownership([valid, malformed].into_iter()), BootOwnership::Blocked);
    }
}
