pub fn online() -> u32 {
    dross_rt::sys::cpu_count()
}
