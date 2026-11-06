use std::{env, fs, path::PathBuf};
fn read(name: &str) -> Vec<u8> {
    println!("cargo:rerun-if-env-changed={name}");
    let path = env::var(name).unwrap_or_else(|_| panic!("supply {name} (see user/rv-usb-fs/README.md)"));
    println!("cargo:rerun-if-changed={path}");
    let metadata = fs::metadata(&path).expect("input file metadata");
    assert!(metadata.is_file(), "{name} must name a regular file");
    fs::read(path).expect("input file")
}
fn u16_at(b: &[u8], at: usize) -> usize { u16::from_le_bytes(b[at..at+2].try_into().unwrap()) as usize }
fn u64_at(b: &[u8], at: usize) -> usize { usize::try_from(u64::from_le_bytes(b[at..at+8].try_into().unwrap())).unwrap() }
/// Keep ELF headers and all file-backed load segments at their original offsets.
/// Section/debug tables are not used by the native loader and are not embedded.
fn compact(mut elf: Vec<u8>) -> Vec<u8> {
    assert!(elf.len() >= 64 && &elf[..6] == b"\x7fELF\x02\x01" && u16_at(&elf,18) == 243 && u16_at(&elf,16) == 2, "RV64 executable ELF required");
    let ph = u64_at(&elf,32); let size = u16_at(&elf,54); let count = u16_at(&elf,56);
    assert_eq!(size,56);
    let mut end = ph.checked_add(size.checked_mul(count).unwrap()).unwrap();
    assert!(end <= elf.len());
    for i in 0..count {
        let at = ph+i*size;
        let kind = u32::from_le_bytes(elf[at..at+4].try_into().unwrap());
        if kind == 1 { end = end.max(u64_at(&elf,at+8).checked_add(u64_at(&elf,at+32)).unwrap()); }
        else if kind != 6 && kind != 0x6474_e551 {
            // Drop optional non-load headers whose payload may live after the
            // final load segment (for example RISC-V attributes).
            elf[at..at+4].fill(0);
        }
    }
    assert!(end <= elf.len()); elf.truncate(end);
    elf[40..48].fill(0); elf[58..64].fill(0);
    elf
}
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (input, output) in [("DROSS_RV_FSD","fsd.elf"),("DROSS_RV_FILE_PROBE","probe.elf")] {
        fs::write(out.join(output), compact(read(input))).unwrap();
    }
    let fixture = read("DROSS_RV_FIXTURE");
    assert_eq!(fixture.len(),16<<20,"fixture must occupy exactly the delegated 16 MiB view");
    assert_eq!(&fixture[1080..1082],&[0x53,0xef],"ext4 superblock required");
    assert_eq!(u32::from_le_bytes(fixture[1048..1052].try_into().unwrap()),2,"4096-byte filesystem blocks required");
    let mut sparse = Vec::new(); let mut records = 0;
    for (i, block) in fixture.chunks_exact(4096).enumerate() {
        if block.iter().any(|&v|v!=0) { sparse.extend_from_slice(&(i as u32).to_le_bytes()); sparse.extend_from_slice(block); records+=1; }
    }
    fs::write(out.join("fixture.bin"),sparse).unwrap();
    fs::write(out.join("fixture.rs"),format!("pub const LOGICAL_BYTES:usize={};\npub const RECORDS:usize={records};\n",fixture.len())).unwrap();
}
