//! Numeric C ABI acceptance without filesystem or device authority.
extern crate dross_host;

unsafe extern "C" {
    fn dross_c_numbers_check() -> i32;
}

fn main() {
    dross_c_runtime::link();
    // SAFETY: the C fixture owns its local buffers and restores the FP control state.
    assert_eq!(unsafe { dross_c_numbers_check() }, 0);
    println!("native-c-numbers: PASS");
    dross_c_runtime::finish();
}
