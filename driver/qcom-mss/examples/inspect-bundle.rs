use qcom_mss::bundle::Bundle;
fn main() {
    let a: Vec<_> = std::env::args().collect();
    let mut bundle = std::fs::read(&a[1]).unwrap();
    let mut mba = std::fs::read(&a[2]).unwrap();
    let canonical = Bundle::parse(&bundle).unwrap().firmware(&mba).unwrap();
    bundle.resize((bundle.len() + 4095) & !4095, 0);
    mba.resize((mba.len() + 4095) & !4095, 0);
    let b = qcom_mss::immutable::modem(&bundle).unwrap();
    let exact_mba = qcom_mss::immutable::mba(&mba).unwrap();
    let f = b.firmware(exact_mba).unwrap();
    assert_eq!(f.mba, canonical.mba);
    assert_eq!(f.modem, canonical.modem);
    println!(
        "canonical bundle={} bytes,{} records; immutable MBA={} bytes;{} LOADs,metadata={} privateNC={},sum_mem={:#x},boot={:#x}; no authentication/physical call",
        bundle.len(),
        b.parts.len(),
        f.mba.len(),
        f.modem.segments.len(),
        f.modem.metadata.len(),
        f.metadata_allocation_bytes(),
        f.code_length,
        f.boot_address
    );
}
