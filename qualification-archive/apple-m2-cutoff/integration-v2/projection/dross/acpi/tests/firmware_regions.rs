extern crate alloc;
#[path = "../../kernel/src/platform/x86/acpi_regions.rs"]
mod firmware_regions;
use firmware_regions::plan;

#[test]
fn shared_and_adjacent_table_pages_use_one_handle_but_keep_exact_subranges() {
    let regions = [
        (0x1010, 36, false),
        (0x1200, 512, false),
        (0x1ff0, 80, false),
        (0x3000, 4096, false),
        (0x6000, 20, false),
    ];
    let maps = plan(&regions).unwrap();
    assert_eq!(maps.len(), 2);
    assert_eq!((maps[0].base, maps[0].size), (0x1000, 0x3000));
    assert_eq!((maps[1].base, maps[1].size), (0x6000, 0x1000));
    for &(physical, len, writable) in &regions {
        assert_eq!(
            maps.iter()
                .filter(|r| r.contains(physical, len, writable))
                .count(),
            1
        );
    }
    assert!(!maps.iter().any(|r| r.contains(0x5000, 1, false)));
}

#[test]
fn facs_write_authority_is_separate_even_when_a_table_shares_its_page() {
    let regions = [
        (0x2000, 64, true),
        (0x2080, 128, false),
        (0x3000, 4096, false),
    ];
    let maps = plan(&regions).unwrap();
    assert_eq!(maps.len(), 2);
    let facs = maps.iter().find(|r| r.writable).unwrap();
    assert_eq!((facs.base, facs.size), (0x2000, 4096));
    assert!(!facs.contains(0x3000, 1, true));
    assert!(
        !maps
            .iter()
            .find(|r| !r.writable)
            .unwrap()
            .contains(0x2000, 64, true)
    );
}

#[test]
fn invalid_lengths_and_rounding_overflow_are_rejected() {
    assert!(plan(&[(0x1000, 0, false)]).is_none());
    assert!(plan(&[(u64::MAX - 3, 8, false)]).is_none());
    assert!(plan(&[(u64::MAX - 4095, 20, false)]).is_none());
    assert!(plan(&[]).unwrap().is_empty());
}
