extern crate dross_host;
mod numeric;
mod upstream {
    include!(concat!(env!("OUT_DIR"), "/execution.rs"));
}
fn main() {
    dross_c_runtime::link();
    unsafe {
        std::env::set_var("LIBWASM_JIT", "off");
    }
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            numeric::run();
            upstream::run();
        })
        .unwrap()
        .join()
        .unwrap();
    dross_c_runtime::finish();
}
