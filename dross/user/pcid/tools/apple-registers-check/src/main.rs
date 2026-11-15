//! Source-function projection compared with production fixed action values.
// no_std like pcid's own apple-pcie-link binary, so native.rs's `use super::*`
// reaches dross_rt's println! without colliding with std's prelude macro.
#![no_std]
extern crate alloc;
extern crate std;
use std::println;
use pcid::apple::link::{self, AccessWidth, BarSize, ChipIdentity, ConfigAction};
#[cfg(test)]
#[path = "../../../src/apple/link/native.rs"]
#[allow(dead_code)]
mod native;

fn main() {
    let sizes = [
        BarSize {
            offset: 0x10,
            mask_low: 0xffff0004,
            mask_high: u32::MAX,
            bytes: 0x10000,
        },
        BarSize {
            offset: 0x18,
            mask_low: 0xff000004,
            mask_high: u32::MAX,
            bytes: 0x1000000,
        },
    ];
    let plan = link::measured_placement(sizes).unwrap();
    assert_eq!(
        (plan.bar0_bus, plan.bar2_bus, plan.bar0_cpu),
        (0xc1000000, 0xc0000000, 0x6c1000000)
    );
    for action in [
        ConfigAction::Bar2Low,
        ConfigAction::Bar2High,
        ConfigAction::Bar0Low,
        ConfigAction::Bar0High,
        ConfigAction::MemoryWindow,
        ConfigAction::DisablePrefetch,
        ConfigAction::SelectChipCommon { before: 0 },
        ConfigAction::RootMemory,
        ConfigAction::WifiMemory,
    ] {
        let (_, offset, width) = action.location();
        println!(
            "W {} {:x} {:08x}",
            if width == AccessWidth::Word16 { 16 } else { 32 },
            offset,
            action.written()
        );
    }
    println!(
        "A {:x} {:x} {:x} {:x}",
        plan.bar2_bus, plan.bar0_bus, plan.bar0_cpu, 0
    );
    for fields in 0..4096u32 {
        let raw = 0x10004387 | fields << 16;
        let id = ChipIdentity::parse(raw).unwrap();
        println!(
            "I {raw:08x} {:x} {} {} {} {}",
            id.chip, id.revision, id.package, id.core_count_field, id.soc_type
        );
    }
}
