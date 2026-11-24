fn main() {
    use std::{env, fs, path::PathBuf};
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/../../user/user.ld");
    println!("cargo:rerun-if-env-changed=DROSS_STD_APP");
    println!("cargo:rerun-if-env-changed=DROSS_STD_CUSTOM_PROGRAM");
    println!("cargo:rerun-if-env-changed=DROSS_STD_GRANTS");
    println!("cargo:rerun-if-env-changed=DROSS_STD_TIMEOUT_MS");
    println!("cargo:rerun-if-env-changed=DROSS_STD_BOOT_EPOCH");
    println!("cargo:rerun-if-env-changed=DROSS_STD_FSD");
    println!("cargo:rerun-if-env-changed=DROSS_STD_RAMDISKD");
    let mut generated = String::from("static GRANTS: &[(&str, &[u8])] = &[\n");
    for line in env::var("DROSS_STD_GRANTS").unwrap_or_default().lines() {
        let (name, path) = line.split_once('\t').expect("grant name and path");
        assert!(!name.is_empty() && !name.contains(['\n', '\r', '\0']));
        generated.push_str(&format!("({name:?}, include_bytes!({path:?})),\n"));
        println!("cargo:rerun-if-changed={path}");
    }
    generated.push_str("];\n");
    match (
        env::var("DROSS_STD_FSD").ok(),
        env::var("DROSS_STD_RAMDISKD").ok(),
    ) {
        (Some(files), Some(disk)) => {
            generated.push_str(&format!("static FILESYSTEM: Option<(&[u8], &[u8])> = Some((include_bytes!({files:?}), include_bytes!({disk:?})));\n"));
            println!("cargo:rerun-if-changed={files}");
            println!("cargo:rerun-if-changed={disk}");
        }
        (None, None) => generated.push_str("static FILESYSTEM: Option<(&[u8], &[u8])> = None;\n"),
        _ => panic!("filesystem acceptance requires both fsd and ramdiskd images"),
    }
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("grants.rs"),
        generated,
    )
    .unwrap();
    if let Ok(app) = std::env::var("DROSS_STD_APP") {
        println!("cargo:rerun-if-changed={app}");
    }
}
