fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/../user.ld");
    println!("cargo:rerun-if-changed=../user.ld");
    println!("cargo:rerun-if-env-changed=OSCAR_MICROPYTHON_LIB");
    let library = std::env::var("OSCAR_MICROPYTHON_LIB").expect("OSCAR_MICROPYTHON_LIB: build with build.py");
    println!("cargo:rustc-link-search=native={library}");
    println!("cargo:rustc-link-lib=static=micropython");
    println!("cargo:rerun-if-changed={library}/libmicropython.a");
}
