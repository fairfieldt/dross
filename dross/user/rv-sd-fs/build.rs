use std::{env, fs, path::PathBuf};
fn read(name: &str) -> Vec<u8> {
    println!("cargo:rerun-if-env-changed={name}");
    let path = env::var(name).unwrap_or_else(|_| panic!("supply {name} (see user/rv-sd-fs/README.md)"));
    println!("cargo:rerun-if-changed={path}");
    fs::read(path).expect("input file")
}
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("fsd.elf"), read("DROSS_RV_FSD")).unwrap();
    // The client is a bin of this package: an empty stand-in while cargo builds it.
    let client = env::var("DROSS_RV_SD_CLIENT").map_or_else(|_| Vec::new(), |_| read("DROSS_RV_SD_CLIENT"));
    fs::write(out.join("client.elf"), client).unwrap();
    let fixture = read("DROSS_RV_FIXTURE");
    assert_eq!(&fixture[1080..1082], &[0x53, 0xef], "ext4 superblock required");
    assert_eq!(u32::from_le_bytes(fixture[1048..1052].try_into().unwrap()), 2, "4096-byte filesystem blocks required");
    let mut sparse = Vec::new();
    let mut records = 0;
    for (i, block) in fixture.chunks_exact(4096).enumerate() {
        if block.iter().any(|&v| v != 0) { sparse.extend_from_slice(&(i as u32).to_le_bytes()); sparse.extend_from_slice(block); records += 1; }
    }
    fs::write(out.join("fixture.bin"), sparse).unwrap();
    fs::write(out.join("fixture.rs"), format!("pub const LOGICAL_BYTES: usize = {};\npub const RECORDS: usize = {records};\n", fixture.len())).unwrap();
}
