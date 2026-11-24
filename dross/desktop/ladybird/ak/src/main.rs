extern crate dross_host;
unsafe extern "C" {
    fn ladybird_ak_probe() -> i32;
}
fn main() {
    dross_c_runtime::link();
    assert_eq!(unsafe { ladybird_ak_probe() }, 0);
    dross_c_runtime::finish();
    println!("ladybird-ak: JSON, UTF, entropy, native threads, stack bounds and sparse cages passed");
}
