//! Host-side validation of the same container parser used by the native driver.
fn main() {
    let path = std::env::args_os().nth(1).expect("usage: inspect-firmware FILE");
    let bytes = std::fs::read(path).expect("read firmware");
    let firmware = deck_wifi::firmware::Firmware::parse(&bytes).expect("valid RTL8822C firmware");
    println!(
        "signature {:#06x}, {}.{}.{}, H2C {}, features {:#x}, {} chunks",
        firmware.signature,
        firmware.version,
        firmware.subversion,
        firmware.subindex,
        firmware.h2c_version,
        firmware.features,
        firmware.chunks()
    );
    for segment in firmware.segments.iter().flatten() {
        println!("{:?} {:#x}: {} bytes", segment.memory, segment.address, segment.bytes.len());
    }
}
