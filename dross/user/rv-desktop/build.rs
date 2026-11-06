use std::{env, fs, path::PathBuf};
fn main() {
    for name in ["DROSS_RV_WINDOWD", "DROSS_RV_TRASH"] {
        println!("cargo:rerun-if-env-changed={name}");
        let file = env::var(name)
            .unwrap_or_else(|_| panic!("use rv64/build.sh rv-desktop to provision {name}"));
        println!("cargo:rerun-if-changed={file}");
        let bytes = fs::read(&file).expect("native desktop ELF");
        assert!(
            bytes.len() > 64
                && &bytes[..6] == b"\x7fELF\x02\x01"
                && u16::from_le_bytes([bytes[18], bytes[19]]) == 243,
            "RV64 ELF required"
        );
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(name);
        fs::write(out, bytes).expect("embed native desktop ELF");
    }
}
