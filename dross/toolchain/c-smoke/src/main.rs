extern crate dross_host;
unsafe extern "C" {
    fn c_set_errno();
    fn c_runtime_check() -> i32;
}
fn main() {
    dross_c_runtime::link();
    unsafe { c_set_errno() };
    assert_eq!(
        std::io::Error::last_os_error().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(unsafe { c_runtime_check() }, 0);
    println!(
        "native-c: allocation, pthread contention/condvar/join/exit, emulated C TLS, clocks, formatting and firmware read passed"
    );
}
