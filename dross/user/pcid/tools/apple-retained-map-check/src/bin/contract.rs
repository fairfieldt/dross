//! Host-only coupled check of the kernel's literal emitted private descriptor.
use apple_retained_map_check::admits_dma_descriptor;
use pcid::apple::link::{self, retained_map};
fn main() {
    let path = std::env::args_os().nth(1).expect("kernel descriptor path");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(admits_dma_descriptor(text.as_bytes(), 1));
    let mut rejects = 0;
    for (key, value) in retained_map::VALUES {
        let entry = format!("{key} {value}\n");
        for changed in [
            text.replace(&entry, ""),
            text.replace(&entry, &format!("{key} wrong\n")),
            text.clone() + &entry,
        ] {
            assert!(!admits_dma_descriptor(changed.as_bytes(), 1));
            rejects += 1;
        }
    }
    for changed in [
        text.replace("@dma", "@dart0"),
        text.clone() + "@extra\n",
        text.clone() + "stop safe\n",
    ] {
        assert!(!admits_dma_descriptor(changed.as_bytes(), 1));
        rejects += 1;
    }
    assert_eq!(link::WINDOWS.len(), 6);
    assert_eq!(link::PROFILE, "j413-pcie-cold-link-v6");
    assert_eq!(link::VERSION, 6);
    println!(
        "PASS emitted kernel capsule13values/1SocDma:1 exact acceptance,{rejects} rejections; fixed six-window profile6. Host data admission only."
    );
}
