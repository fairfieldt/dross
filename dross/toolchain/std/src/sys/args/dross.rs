pub use super::common::Args;
use crate::ffi::OsString;
unsafe extern "C" {
    fn dross_host_arg(index: usize, bytes: *mut u8, capacity: usize) -> isize;
}
pub fn args() -> Args {
    let mut args = Vec::new();
    for index in 0.. {
        let length = unsafe { dross_host_arg(index, crate::ptr::null_mut(), 0) };
        if length < 0 {
            break;
        }
        let mut bytes = vec![0; length as usize];
        let copied = unsafe { dross_host_arg(index, bytes.as_mut_ptr(), bytes.len()) };
        assert_eq!(copied, length, "argument changed during startup");
        // The host passes UTF-8 bootstrap values.
        args.push(OsString::from(
            String::from_utf8(bytes).expect("UTF-8 argument"),
        ));
    }
    Args::new(args)
}
