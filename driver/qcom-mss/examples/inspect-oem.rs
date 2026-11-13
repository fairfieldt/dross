//! Host-only complete firmware plan from the exact retained OEM FAT assets.
use qcom_mss::{
    assign::{Assignment, Owners, Range},
    firmware::Firmware,
};
use std::{collections::BTreeMap, fs, path::PathBuf};
fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("OEM modem FAT image path"));
    let out = PathBuf::from(std::env::args().nth(2).expect("source-vector output path"));
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("smp2p-outbound.bin"),qcom_mss::smp2p::outbound_image()).unwrap();
    let mba = fs::read(dir.join("mba.mbn")).unwrap();
    let mdt = fs::read(dir.join("modem.mdt")).unwrap();
    let mut parts = BTreeMap::new();
    for n in 0..128 {
        if let Ok(b) = fs::read(dir.join(format!("modem.b{n:02}"))) {
            parts.insert(n, b);
        }
    }
    let p = Firmware::parse(&mba, &mdt, |n| parts.get(&n).map(Vec::as_slice)).unwrap();
    assert_eq!(p.modem.metadata, mdt);
    println!(
        "OEM MBA bytes={} destination={:#x}; modem metadata={} allocation={} LOADs={} sum_mem={:#x} boot={:#x} footprint={:#x}; host plan only",
        p.mba.len(),
        p.mba_destination(),
        p.modem.metadata.len(),
        p.metadata_allocation_bytes(),
        p.modem.segments.len(),
        p.code_length,
        p.boot_address,
        p.modem.footprint
    );
    for (name, from, to) in [
        ("hlos-q6", Owners::Hlos, Owners::Q6),
        ("q6-hlos", Owners::Q6, Owners::Hlos),
        ("shared-q6", Owners::Shared, Owners::Q6),
        ("hlos-shared", Owners::Hlos, Owners::Shared),
    ] {
        let sealed = unsafe { Assignment::new(Range::MPSS, from, to).unwrap().seal(0x88000000) }.unwrap();
        fs::write(out.join(format!("{name}.bin")), sealed.plan.bytes).unwrap();
    }
}
