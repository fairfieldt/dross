extern crate dross_host;
unsafe extern "C" { fn ladybird_skia_probe(font: *const u8, length: usize) -> i32; }
fn main() {
    dross_c_runtime::link();
    let boot = dross_host::take_bootstrap().expect("renderer bootstrap");
    ladybird_native_graphics::initialize(&boot).expect("renderer graphics provider");
    for (_, handle) in boot.handles {
        let _ = dross_rt::sys::close(handle);
    }
    let font = include_bytes!("../../../fonts/NotoSans-Regular.ttf");
    let result = unsafe { ladybird_skia_probe(font.as_ptr(), font.len()) };
    if result != 0 {
        eprintln!("ladybird-skia: pixel/GL check failed: {result}");
    }
    dross_c_runtime::finish();
    ladybird_native_graphics::finish();
    assert_eq!(result, 0);
    println!("ladybird-skia: raster and Ganesh GL pixels, text, resize, context switching and retirement passed");
}
