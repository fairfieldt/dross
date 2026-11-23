// SPDX-License-Identifier: GPL-2.0-only
//! The NGD instance a SELECT request carries: 0 for the built-in controller, 1 for the WCN, and
//! nothing above 1.
//!
//! Linux `qcom-ngd-ctrl.c:474` sends `req.instance = ngd id >> 1`; the board's tree gives the WCN's
//! controller `/soc/slim@17240000` `cell-index = <3>`, so its request carries 1 while the built-in
//! controller (id 0) carries 0.

use qcom_audio::lpass_ns::Channel;
use qcom_audio::Error;

/// The instance field of a SELECT request, read back out of the frame it goes in.
fn instance_of(frame: &[u8]) -> u32 {
    // The request's seven-byte header, then TLVs: id (1 byte), length (2 bytes little-endian),
    // value.
    let mut i = 7;
    while i + 3 <= frame.len() {
        let kind = frame[i];
        let len = u16::from_le_bytes([frame[i + 1], frame[i + 2]]) as usize;
        let value = &frame[i + 3..i + 3 + len];
        if kind == 1 && len == 4 {
            return u32::from_le_bytes([value[0], value[1], value[2], value[3]]);
        }
        i += 3 + len;
    }
    panic!("no instance field in {frame:02x?}");
}

#[test]
fn the_built_in_controller_selects_zero() {
    let frame = Channel::select_frame(0, 1).expect("a select");
    assert_eq!(instance_of(&frame), 0, "the built-in controller's instance");
}

#[test]
fn the_wcn_selects_one() {
    // `/soc/slim@17240000` has `cell-index = <3>`; the request carries `id >> 1` = 1.
    let frame = Channel::select_frame(1, 1).expect("a select");
    assert_eq!(instance_of(&frame), 1, "the WCN's instance");
}

#[test]
fn a_selector_above_one_is_refused() {
    for instance in [2u8, 3, 0xff] {
        assert_eq!(Channel::select_frame(instance, 1), Err(Error::Invalid), "instance {instance}");
    }
}

#[test]
fn the_cell_index_gives_the_instance() {
    // The stock built-in controller is `cell-index = <1>` and the WCN `<3>`; `id >> 1` gives 0 and
    // 1. A cell-index this build does not have is refused, not mapped to something else.
    assert_eq!(Channel::select_instance(1), Ok(0), "the built-in controller");
    assert_eq!(Channel::select_instance(3), Ok(1), "the WCN");
    for index in [0u8, 2, 4, 0xff] {
        assert_eq!(Channel::select_instance(index), Err(Error::Unsupported), "cell-index {index}");
    }
}
