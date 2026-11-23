extern crate dross_host;
unsafe extern "C" { fn ladybird_unicode_probe() -> i32; }
fn main() {
    dross_c_runtime::link();
    assert_eq!(unsafe { ladybird_unicode_probe() }, 0);
    dross_c_runtime::finish();
    println!("ladybird-unicode: ICU normalization, segmentation, collation, timezone and LLVM math passed");
}
