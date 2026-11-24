extern crate dross_host;
unsafe extern "C" { fn ladybird_skia_probe(font: *const u8, length: usize) -> i32; }
fn main() {
    dross_c_runtime::link();
    let font = include_bytes!("../../../fonts/NotoSans-Regular.ttf");
    assert_eq!(unsafe { ladybird_skia_probe(font.as_ptr(), font.len()) }, 0);
    dross_c_runtime::finish();
    println!("ladybird-skia: native raster, FreeType text and threaded semaphore passed");
}
