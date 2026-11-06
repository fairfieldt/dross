//! This portability layer uses nanoseconds as its scheduler clock everywhere.
pub fn now_ns() -> u64 {
    dross_rt::sys::clock()
}
pub fn tsc_at_ns(ns: u64) -> u64 {
    ns
}
pub fn tsc_to_ns(value: u64) -> u64 {
    value
}
pub fn ns_to_tsc(value: u64) -> u64 {
    value
}
