extern crate dross_host;
fn entropy(bytes: &mut [u8]) -> Result<(), getrandom02::Error> {
    dross_rt::sys::random(bytes).map_err(|_| getrandom02::Error::UNSUPPORTED)
}
getrandom02::register_custom_getrandom!(entropy);
fn main() {
    dross_c_runtime::link();
    ladybird_native_core::link();
    std::hint::black_box(libipc_rust::transport_native::TransportNative::is_open);
    let mut allowed = true;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--disable-network" => allowed = false,
            _ => panic!("unsupported native WebRTCClient argument: {argument}"),
        }
    }
    let mut boot = dross_host::take_bootstrap().expect("WebRTCClient bootstrap");
    let index = boot
        .handles
        .iter()
        .position(|(name, _)| name == "ladybird-control")
        .expect("WebRTCClient control channel");
    let channel =
        unsafe { dross_rt::owned::OwnedHandle::from_raw(boot.handles.swap_remove(index).1) };
    ladybird_native_core::install_startup_transport(channel).expect("startup transport");
    for (_, handle) in boot.handles {
        let _ = dross_rt::sys::close(handle);
    }
    let status = std::thread::Builder::new()
        .name("WebRTCClient".into())
        .stack_size(8 << 20)
        .spawn(move || unsafe {
            webrtcclient_service::webrtc_client_run(std::ptr::null(), 0, allowed)
        })
        .unwrap()
        .join()
        .unwrap();
    dross_c_runtime::finish();
    std::process::exit(status);
}
