use qcom_mdt::{
    Image, Region,
    scm::{Call, Request, Response},
};
use std::{collections::BTreeMap, fs, path::PathBuf};
fn encode(r: [u64; 8]) -> Vec<u8> {
    r.into_iter().flat_map(u64::to_le_bytes).collect()
}
fn main() {
    let mut a = std::env::args().skip(1);
    let firmware = PathBuf::from(a.next().expect("firmware dir"));
    let source = PathBuf::from(a.next().expect("source output"));
    // Keep generic Linux reference semantics explicit; the fixed native request
    // is the matching R11 probe and must be checked against stock Image bytes.
    assert_eq!(fs::read(source.join("probe.bin")).unwrap(), encode([0xc2000601, 1, 0x02000601, 0, 0, 0, 0, 0]));
    fs::write(source.join("stock-probe.bin"), encode(Request::Probe64.registers(qcom_mdt::scm::GPU_PAS).unwrap())).unwrap();
    let mut parts = BTreeMap::new();
    for n in 0u16..128 {
        if let Ok(b) = fs::read(firmware.join(format!("a630_zap.b{n:02}"))) {
            parts.insert(n, b);
        }
    }
    for (extension, prefix) in [("elf", "full"), ("mdt", "split")] {
        let bytes = fs::read(firmware.join(format!("a630_zap.{extension}"))).unwrap();
        let plan = Image::parse(&bytes).unwrap().plan(Region::GPU_ZAP, |n| parts.get(&n).map(Vec::as_slice)).unwrap();
        plan.validate_gpu_zap().unwrap();
        assert_eq!(plan.metadata, fs::read(source.join(format!("{prefix}-metadata.bin"))).unwrap());
        assert_eq!(plan.staged_bytes().unwrap(), fs::read(source.join(format!("{prefix}-staged.bin"))).unwrap());
    }
    for (request, name) in [
        (Request::Supported, "support"),
        (Request::InitImage { metadata_address: 0x88000000, metadata_bytes: 6684 }, "init"),
        (Request::MemSetup { region: Region::GPU_ZAP, image_bytes: 4096 }, "memory"),
        (Request::AuthAndReset, "auth"),
        (Request::Shutdown, "shutdown"),
    ] {
        assert_eq!(encode(request.registers(qcom_mdt::scm::GPU_PAS).unwrap()), fs::read(source.join(format!("{name}.bin"))).unwrap());
    }
    let mut call =
        Call::new(
            Request::InitImage { metadata_address: 0x88000000, metadata_bytes: 6684 },
            qcom_mdt::scm::GPU_PAS,
            0,
            100,
        ).unwrap();
    call.next(0).unwrap();
    call.returned(Response { a0: 1, a1: 42, a2: 0, a3: 0, a6: 0xabcdef }, 1).unwrap();
    assert_eq!(encode(call.next(2).unwrap().unwrap()), fs::read(source.join("resume.bin")).unwrap());
    println!("Actual Linux MDT metadata/load output, PAS descriptors and Qualcomm A6-resume frames match");
}
