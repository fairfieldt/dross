pub fn reset(reason: &str, _: bool, _: u64) -> ! {
    let _ = reason;
    if let Some(h) = crate::mem::system_handle() {
        let _ = dross_rt::sys::raw(94, [h.0 as u64, 0, 0, 0, 0, 0]);
    }
    dross_rt::sys::exit(-1)
}
