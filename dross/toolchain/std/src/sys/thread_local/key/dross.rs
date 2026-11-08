use crate::sys::pal;
pub type Key = usize;
pub fn create(dtor: Option<unsafe extern "C" fn(*mut u8)>) -> Key {
    unsafe { pal::dross_host_tls_create(dtor) }
}
pub unsafe fn destroy(key: Key) {
    unsafe { pal::dross_host_tls_destroy(key) };
}
pub unsafe fn get(key: Key) -> *mut u8 {
    unsafe { pal::dross_host_tls_get(key) }
}
pub unsafe fn set(key: Key, value: *mut u8) {
    unsafe { pal::dross_host_tls_set(key, value) };
}
