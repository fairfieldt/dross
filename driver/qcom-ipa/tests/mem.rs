//! The v3.5.1 local memory layout, its canaries and the fit check.

use qcom_ipa::Error;
use qcom_ipa::mem;

#[test]
fn layout_is_ordered_and_does_not_overlap() {
    let mut previous_end = 0;
    for region in mem::LAYOUT.iter() {
        // The canaries sit immediately before the region, so the region must
        // start after its own canary words and after the previous region.
        assert!(region.canary_offset() >= previous_end, "{:?} overlaps its predecessor", region.id);
        assert_eq!(region.offset % 8, 0, "{:?} is not 8-byte aligned", region.id);
        assert!(region.size % 8 == 0 || region.id == mem::Id::Modem);
        previous_end = region.offset + region.size;
    }
    assert_eq!(mem::END, previous_end);
}

#[test]
fn layout_matches_ipa_data_v3_5_1() {
    // Spot checks of the regions this driver names.
    assert_eq!(mem::find(mem::Id::ModemHeader).offset, 0x0688);
    assert_eq!(mem::find(mem::Id::ModemHeader).size, 0x0140);
    assert_eq!(mem::find(mem::Id::ModemProcCtx).offset, 0x07d0);
    assert_eq!(mem::find(mem::Id::ApProcCtx).offset, 0x09d0);
    assert_eq!(mem::find(mem::Id::Modem).size, 0x1024);
    assert_eq!(mem::find(mem::Id::UcEventRing).offset, 0x1c00);
    assert_eq!(mem::find(mem::Id::UcEventRing).canary_count, 1);
    assert_eq!(mem::find(mem::Id::V4Filter).canary_count, 2);
    // 120-byte tables of 64-bit slots: 14 filter entries after the bitmap, 15
    // route entries.
    assert_eq!(mem::FILTER_COUNT, 14);
    assert_eq!(mem::ROUTE_COUNT, 15);
}

#[test]
fn canary_words_sit_before_their_region() {
    let region = mem::find(mem::Id::V4Filter);
    let words: Vec<(u32, u32)> = mem::canaries(region).collect();
    assert_eq!(words.len(), 2);
    assert_eq!(words[0], (0x0308 - 8, 0xdead_beef));
    assert_eq!(words[1], (0x0308 - 4, 0xdead_beef));
    // A canary read back as anything else is a failure.
    let mut words = std::collections::BTreeMap::new();
    for (offset, value) in mem::canaries(region) {
        words.insert(offset, value);
    }
    assert_eq!(mem::check_canaries(region, |offset| words[&offset]), Ok(()));
    words.insert(0x0308 - 4, 0);
    assert_eq!(mem::check_canaries(region, |offset| words[&offset]), Err(Error::Canary));
}

#[test]
fn a_layout_that_fits_is_accepted() {
    // The usual case on this SoC: base 0, the whole 0x2000 window advertised.
    assert_eq!(mem::check(0, 0x2000, 0x2000), Ok(0x2000));
    // A smaller advertised size still fits the layout only if it reaches 0x2000.
    assert_eq!(mem::check(0, 0x1000, 0x2000), Err(Error::Layout));
    // The mapped window smaller than the layout cannot work either.
    assert_eq!(mem::check(0, 0x2000, 0x1000), Err(Error::Layout));
}

#[test]
fn a_base_offset_that_would_push_the_layout_out_of_the_mapping_is_refused() {
    // This is the check the IPA owner runs before reporting the base to the
    // modem service: a base plus the layout must still fit inside 0x2000.
    assert_eq!(mem::check(0x1000, 0x2000, 0x2000), Err(Error::Layout));
    assert_eq!(mem::check(0x1000, 0x1000, 0x2000), Err(Error::Layout));
    // Not 8-byte aligned is refused before any arithmetic matters.
    assert_eq!(mem::check(4, 0x2000, 0x2000), Err(Error::Range));
}
