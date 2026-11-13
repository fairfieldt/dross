// SPDX-License-Identifier: GPL-2.0-or-later
//! Actual read-only EROM prefix, not a complete topology or a GCI address.
//! Primary original632B capsule: results/apple-m2/20261110-preflight/
//! wifi-otp/native-1/snapshot/stdout.bin, SHA256 below. The raw capsule stays
//! in primary evidence; these static descriptor words are a decoder regression.
pub const SNAPSHOT_SHA256: &str =
    "7a7d71ed1005d3b67f2eb38e4a780764de0c2e1f0fcbefd7cd919a84e84a23f1";
pub const WORDS: [u32; 20] = [
    0x4bf80001, 0x45084411, 0x00000003, 0x18000005, 0x1c000135, 0x04000000, 0x181000c5, 0x18103185,
    0x4bf83c01, 0x47084411, 0x00000103, 0x18001005, 0x18002005, 0x18003005, 0x08000135, 0x08000000,
    0x0000013d, 0x80000000, 0x00000008, 0x80000000,
];
