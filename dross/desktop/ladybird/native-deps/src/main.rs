extern crate dross_host;
unsafe extern "C" {
    fn ladybird_dependencies_probe(font: *const u8, length: usize) -> i32;
    fn ladybird_codecs_probe(avif: *const u8, length: usize) -> i32;
    fn dross_directory_open(path: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn dross_directory_next(directory: *mut std::ffi::c_void, name: *mut *const std::ffi::c_char) -> i32;
    fn dross_directory_close(directory: *mut std::ffi::c_void);
}
fn main() {
    dross_c_runtime::link();
    let font = include_bytes!("../../../fonts/NotoSans-Regular.ttf");
    assert_eq!(unsafe { ladybird_dependencies_probe(font.as_ptr(), font.len()) }, 0);
    let avif = include_bytes!(concat!(env!("OUT_DIR"), "/white.avif"));
    assert_eq!(unsafe { ladybird_codecs_probe(avif.as_ptr(), avif.len()) }, 0);
    if std::env::args().any(|argument| argument == "file-check") {
        std::fs::create_dir("/certificate-config").unwrap();
        std::fs::write("/certificate-config/a.cnf", b"a").unwrap();
        std::fs::write("/certificate-config/b.cnf", b"b").unwrap();
        unsafe {
            let directory = dross_directory_open(c"/certificate-config".as_ptr());
            assert!(!directory.is_null());
            let mut names = Vec::new();
            loop {
                let mut name = std::ptr::null();
                let result = dross_directory_next(directory, &mut name);
                if result == 0 { assert!(name.is_null()); break; }
                assert_eq!(result, 1);
                names.push(std::ffi::CStr::from_ptr(name).to_str().unwrap().to_owned());
            }
            dross_directory_close(directory);
            names.sort();
            assert_eq!(names, ["a.cnf", "b.cnf"]);
            assert!(dross_directory_open(c"/../outside".as_ptr()).is_null());
            assert!(dross_directory_open(c"/certificate-config/missing".as_ptr()).is_null());
        }
        std::fs::remove_dir_all("/certificate-config").unwrap();
        println!("native-deps: delegated directory iteration and confinement passed");
    }
    dross_c_runtime::finish();
    println!("ladybird-dependencies: entropy, SHA256, TLS trust, font shaping and codecs passed");
}
