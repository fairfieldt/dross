use std::{env,path::PathBuf,process::Command};
fn main() {
    let here=PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let arch=env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source=here.join("../../target/upstream");
    let header=PathBuf::from(env::var_os("LADYBIRD_GC_HEADER").expect("LADYBIRD_GC_HEADER is the generated native LibGC RustFFI.h"));
    let gc = if let Some(prebuilt) = env::var_os("LADYBIRD_GC_BUILD") {
        let directory = PathBuf::from(prebuilt);
        let manifest = directory.join("build.json");
        assert!(Command::new("python3").arg("-c").arg("import hashlib,json,sys; m=json.load(open(sys.argv[1])); assert m['arch']==sys.argv[2]; assert m['header_sha256']==hashlib.sha256(open(sys.argv[3],'rb').read()).hexdigest()")
            .arg(&manifest).arg(&arch).arg(&header).status().unwrap().success());
        for file in [manifest, directory.join("libladybird_gc_native.a"), directory.join("ak/libladybird_ak_core.a")] {
            println!("cargo:rerun-if-changed={}", file.display());
        }
        directory
    } else {
        let directory = out.join("gc");
        assert!(Command::new("python3").arg(here.join("../build.py")).arg("--source").arg(source)
            .arg("--out").arg(&directory).arg("--gc-header").arg(&header).arg("--arch").arg(&arch).status().unwrap().success());
        directory
    };
    assert!(Command::new("python3").arg(here.join("../../../../toolchain/mesa/build-cxx.py"))
        .arg("--out-dir").arg(out.join("cxx")).arg("--arch").arg(&arch).status().unwrap().success());
    for p in [gc.clone(),gc.join("ak"),out.join("cxx")] { println!("cargo:rustc-link-search=native={}",p.display()); }
    for name in ["ladybird_gc_native","ladybird_ak_core","nativecxx"] { println!("cargo:rustc-link-lib=static={name}"); }
    for name in ["../build.py","../native.patch","../SystemDross.cpp","../FileSystemDross.cpp","../ProcessDross.cpp","../AnonymousBufferDross.cpp","../MappingDross.cpp","../MappedFileDross.cpp","../DirIteratorDross.cpp","../EmbeddingDross.cpp","../NativeChannelStream.h","../NativeChannelStream.cpp","../EventLoopDross.h","../EventLoopDross.cpp","../native.h","../probe.cpp"] { println!("cargo:rerun-if-changed={name}"); }
    println!("cargo:rerun-if-changed={}",header.display());
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_HEADER");
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
}
