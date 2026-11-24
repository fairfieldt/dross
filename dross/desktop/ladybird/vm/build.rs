fn main() {
    for name in ["OSCAR_LADYBIRD_SESSION", "OSCAR_LADYBIRD_WINDOWD"] {
        println!("cargo:rerun-if-env-changed={name}");
        let path = std::env::var(name).expect("build the native desktop services first");
        println!("cargo:rerun-if-changed={path}");
    }
}
