// SPDX-License-Identifier: GPL-2.0-only
#[path = "../src/periods.rs"]
mod periods;
use periods::*;
unsafe extern "C" {
    fn linux_descriptor(base: u64, length: u64, period: u64, submitted: u64, out: *mut u32) -> i32;
    fn linux_occupied(ring: u32) -> i32;
    fn linux_report(
        input: *const u32,
        counter: *mut u64,
        unknown: *mut u32,
        flags: *mut u32,
    ) -> i32;
}
#[test]
fn exact_linux_descriptor_function_matches_every_fixed_span() {
    for base in [
        0x4000,
        0x8000,
        0x10000,
        0x1234_0000,
        0x7fff_0000,
        (1u64 << 32) - BACKING_BYTES,
    ] {
        let layout = Layout::new(base, BACKING_BYTES).unwrap();
        for ordinal in 0..4 {
            let mut out = [0; 4];
            assert_eq!(
                unsafe {
                    linux_descriptor(
                        base,
                        BACKING_BYTES,
                        PERIOD_BYTES,
                        ordinal as u64 * PERIOD_BYTES,
                        out.as_mut_ptr(),
                    )
                },
                0
            );
            assert_eq!(layout.descriptor(ordinal).unwrap(), out);
            assert_eq!(out[3] & (1 << 17), 0); // Never ADMAC REPEAT.
        }
    }
}
#[test]
fn exact_linux_ring_function_agrees_on_all_twenty_admitted_states() {
    let mut admitted = 0;
    let mut refused = 0;
    for write in 0..4 {
        for read in 0..4 {
            for flags in [0, 0x100, 0x200, 0x300] {
                let raw = write | read << 4 | flags;
                match Ring::decode(raw) {
                    Ok(ring) => {
                        admitted += 1;
                        assert_eq!(ring.occupied as i32, unsafe { linux_occupied(raw) });
                    }
                    Err(_) => refused += 1,
                }
            }
        }
    }
    assert_eq!(admitted, 20);
    assert_eq!(refused, 44);
}
#[test]
fn exact_linux_report_drain_function_matches_full_u64_opaque_words() {
    for input in [
        [0, 0, 0, 0],
        [u32::MAX, 0, 1, 1 << 26],
        [0, u32::MAX, u32::MAX, u32::MAX],
        [0x89ab_cdef, 0xfedc_ba98, 0x1234_5678, 0xa500_0000],
    ] {
        let mut counter = 0;
        let mut unknown = 0;
        let mut flags = 0;
        assert_eq!(
            unsafe { linux_report(input.as_ptr(), &mut counter, &mut unknown, &mut flags) },
            1
        );
        assert_eq!(
            Report::from_words(input),
            Report {
                counter,
                unknown,
                flags
            }
        );
    }
}
