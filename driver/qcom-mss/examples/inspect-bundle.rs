use qcom_mss::bundle::Bundle;
fn main() {
    let a: Vec<_> = std::env::args().collect();
    let bundle = std::fs::read(&a[1]).unwrap();
    let mba = std::fs::read(&a[2]).unwrap();
    let b = Bundle::parse(&bundle).unwrap();
    let f = b.firmware(&mba).unwrap();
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
