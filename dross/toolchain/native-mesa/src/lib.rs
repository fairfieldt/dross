//! RADV's transport to gpud and its native Memory descriptors, inside the RADV driver module.
mod descriptors;
unsafe extern "C" {
    fn dross_mesa_gpud_initialize(channel: u32) -> i32;
    fn dross_mesa_gpud_hold_factory(channel: u32) -> i32;
    fn dross_mesa_gpud_successful_work(out: *mut u64);
}

/// Successful owner submissions and completed fence waits, each as
/// `(count,total_ns,max_ns)`. Failed requests and pending polls are excluded.
pub fn successful_work() -> [(u64, u64, u64); 2] {
    let mut values = [0; 6];
    unsafe { dross_mesa_gpud_successful_work(values.as_mut_ptr()) };
    [(values[0], values[1], values[2]), (values[3], values[4], values[5])]
}

/// Admits this program's one fresh gpud connection, which the module owns from here on. A renderer never
/// shares its stateful DRM connection with its supervisor or another program. 0 or the adapter's status.
pub fn initialize_channel(channel: u32) -> i32 {
    // Mesa/ACO's C++ tables require .init_array constructors before any driver call.
    dross_c_runtime::link();
    unsafe { dross_mesa_gpud_initialize(channel) }
}

/// Keeps the GPU service's factory, which the module owns from here on: when gpud restarts, the next device the
/// program makes connects through it. 0 or the adapter's status.
pub fn hold_factory(channel: u32) -> i32 {
    let status = unsafe { dross_mesa_gpud_hold_factory(channel) };
    if status != 0 {
        let _ = dross_rt::sys::close(dross_rt::sys::Handle(channel));
    }
    status
}
