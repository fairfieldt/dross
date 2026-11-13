//! Host-only validation of the official OnePlus SDM845 modem/ADSP split images.
use qcom_mdt::{Image, Region};
use std::{collections::BTreeMap, fs, path::PathBuf};
fn main() {
    let firmware = PathBuf::from(std::env::args().nth(1).expect("modem FAT image directory"));
    for (name, region) in [
        ("modem", Region { base: 0x8e000000, size: 0x7800000 }),
        ("adsp", Region { base: 0x8c500000, size: 0x1a00000 }),
    ] {
        let bytes = fs::read(firmware.join(format!("{name}.mdt"))).unwrap();
        let mut parts = BTreeMap::new();
        for n in 0u16..128 {
            if let Ok(b) = fs::read(firmware.join(format!("{name}.b{n:02}"))) {
                parts.insert(n, b);
            }
        }
        let image = Image::parse(&bytes).unwrap();
        let plan = image.plan(region, |n| parts.get(&n).map(Vec::as_slice)).unwrap();
        assert_eq!(plan.metadata, bytes);
        assert!(plan.relocatable);
        let payload: usize = plan.segments.iter().map(|s| s.data.len()).sum();
        println!(
            "{name}: metadata={} code={} segments={} footprint={:#x} region={:#x}+{:#x} relocation={:#x}; host plan only",
            plan.metadata.len(),
            payload,
            plan.segments.len(),
            plan.footprint,
            plan.region.base,
            plan.region.size,
            plan.relocation_base
        );
    }
}
