extern crate dross_host;
unsafe extern "C" {
    fn mesa_native_check() -> i32;
    fn mesa_native_finalized() -> i32;
}
fn main() {
    dross_c_runtime::link();
    assert_eq!(unsafe { mesa_native_check() }, 0);
    dross_c_runtime::finish();
    assert_eq!(unsafe { mesa_native_finalized() }, 1);
    println!("native-mesa: ACO AMD machine-code generation passed without unixd");
}
