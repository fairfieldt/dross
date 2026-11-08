pub fn fill_bytes(bytes: &mut [u8]) {
    if !unsafe { crate::sys::pal::dross_host_random(bytes.as_mut_ptr(), bytes.len()) } {
        panic!("random source unavailable");
    }
}
