extern crate dross_host;
#[path = "../../mesa-frame/native.rs"]
mod native;
unsafe extern "C" {
    fn dross_native_channel_test() -> i32;
}
fn main() {
    dross_c_runtime::link();
    assert_eq!(unsafe { dross_native_channel_test() }, 0);
    dross_c_runtime::finish();
}
