// SPDX-License-Identifier: MIT
extern crate dross_c_runtime;
unsafe extern "C" {
    fn portable_flap_smoke() -> i32;
}
fn main() {
    assert_eq!(unsafe { portable_flap_smoke() }, 0);
    println!("Ladybird portable Flap native VM: success");
}
