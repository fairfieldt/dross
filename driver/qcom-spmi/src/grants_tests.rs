// SPDX-License-Identifier: GPL-2.0-only
use crate::grants::*;
use crate::inventory::READ_GRANTS;
use std::collections::HashSet;
use std::{format, vec::Vec};

#[test]
fn every_grant_can_be_duplicated_and_transferred_to_a_program() {
    // init gives a program its handles with `dup` (user/init `take_ends`); without the duplicate right the name is
    // "no handle of that name", as irq-quiet-1 and led-1 showed.
    for row in GRANTS {
        assert!(row.rights & DUPLICATE != 0 && row.rights & TRANSFER != 0, "{}", row.name);
    }
}

#[test]
fn every_grant_carries_the_right_its_call_checks() {
    for row in GRANTS {
        match row.kind {
            Kind::PmicRead { .. } => assert!(row.rights & READ != 0, "{}", row.name),
            Kind::Control { .. } | Kind::Irq { .. } => assert!(row.rights & WRITE != 0, "{}", row.name),
            Kind::PinPage { .. } => assert!(row.rights & (READ | MAP) == READ | MAP && row.rights & WRITE == 0, "{}", row.name),
        }
    }
}

#[test]
fn names_are_unique_and_prefixed_by_kind() {
    let mut seen = HashSet::new();
    for row in GRANTS {
        assert!(seen.insert(row.name), "{}", row.name);
        let prefix = if matches!(row.kind, Kind::PinPage { .. }) { "hardware/" } else { "resource/" };
        assert!(row.name.starts_with(prefix), "{}", row.name);
        assert!(find(row.name) == Some(&row));
    }
}

#[test]
fn read_rows_are_the_inventory_table() {
    let rows: Vec<_> = GRANTS.iter().filter_map(|r| match r.kind {
        Kind::PmicRead { slave, first, len } => Some((r.name, slave, first, len)),
        _ => None,
    }).collect();
    assert_eq!(rows.len(), READ_GRANTS.len());
    for (row, table) in rows.iter().zip(READ_GRANTS) {
        assert_eq!(row.0, format!("resource/{}", table.0));
        assert_eq!((row.1, row.2, row.3), (table.1, table.2, table.3));
    }
}

#[test]
fn pin_pages_and_interrupt_lines_match_the_tlmm_crate_and_the_stock_tree() {
    for row in GRANTS {
        if let Kind::PinPage { pin, page } = row.kind {
            assert_eq!(qcom_tlmm::address(pin, qcom_tlmm::CTL), Ok(page), "{}", row.name);
            assert_eq!(row.name, format!("hardware/qcom-tlmm-gpio{pin}"));
        }
    }
    let irqs: Vec<u64> = GRANTS.iter().filter_map(|r| if let Kind::Irq { intid } = r.kind { Some(intid) } else { None }).collect();
    // SPI 481 (stock `qcom,spmi@c440000` periph_irq) and SPI 208 (TLMM summary).
    assert_eq!(irqs, [481 + 32, qcom_tlmm::SUMMARY_INTID as u64]);
}

#[test]
fn control_profiles_are_distinct() {
    let profiles: Vec<u64> = GRANTS.iter().filter_map(|r| if let Kind::Control { profile } = r.kind { Some(profile) } else { None }).collect();
    assert_eq!(profiles, [1, 2, 3]);
}
