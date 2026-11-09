use dross_rt::bootstrap::Bootstrap;
unsafe extern "C" {
    fn mesa_init_constructed() -> u32;
    fn mesa_init_destroyed() -> u32;
}
fn main() {
    assert_eq!(unsafe { mesa_init_constructed() }, 0);
    let missing_gpu = Bootstrap { handles: Vec::new(), values: Vec::new() };
    // Exercise the production initializer, including its pre-GPU error path.
    // Calling dross_c_runtime::link directly here would mask the regression.
    assert!(dross_native_mesa::initialize(&missing_gpu).is_err());
    assert_eq!(unsafe { mesa_init_constructed() }, 1);
    assert!(dross_native_mesa::initialize(&missing_gpu).is_err());
    assert_eq!(unsafe { mesa_init_constructed() }, 1);
    dross_c_runtime::finish();
    assert_eq!(unsafe { mesa_init_destroyed() }, 1);
    println!("native-mesa-init: shared initializer ran C++ constructor exactly once");
}
