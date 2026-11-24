extern crate dross_host;
unsafe extern "C" { fn ladybird_angle_probe() -> i32; }
fn main() {
    dross_c_runtime::link();
    let boot = dross_host::take_bootstrap().expect("ANGLE bootstrap");
    ladybird_native_graphics::initialize(&boot).expect("ANGLE graphics provider");
    let result = unsafe { ladybird_angle_probe() };
    assert_eq!(result, 0, "native ANGLE validation probe");
    dross_c_runtime::finish();
    ladybird_native_graphics::finish();
    println!("ladybird-angle: WebGL1/2 robust initialization, shader validation, pixels, bounds, context switching and retirement passed");
}
