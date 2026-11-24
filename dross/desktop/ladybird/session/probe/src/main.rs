extern crate dross_host;
use libweb_bindings_rust as _;
use libweb_content_blocker_rust as _;
use libgc_rust as _;
use libxml_rust as _;
use libimagedecoders_rust as _;
unsafe extern "C" { fn ladybird_session_probe() -> i32; }
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::thread::Builder::new().name("Session acceptance".into()).stack_size(16 << 20)
        .spawn(|| {
            let deadline = dross_rt::deadline::Deadline::FOREVER;
            let mut files = dross_host::files(deadline).expect("private profile");
            let space = files.space("", deadline).expect("volume capacity");
            assert!(space.total_bytes > 0 && space.free_bytes > 0 && space.free_bytes < space.total_bytes);
            let mut readonly = files.open_directory("", false, deadline).unwrap();
            assert_eq!(readonly.space("", deadline).unwrap(), space);
            assert!(readonly.space("../", deadline).is_err());
            assert!(readonly.space("missing", deadline).is_err());
            dross_sqlite::initialize(dross_sqlite::Config { files, working_directory: "/".into(), temporary_directory: "/".into() }).unwrap();
            assert_eq!(unsafe { ladybird_session_probe() }, 0);
        }).unwrap().join().unwrap();
    println!("ladybird-session: native SQLite migration, persisted history, recovery, closed tabs and volume capacity passed");
    dross_c_runtime::finish();
}
