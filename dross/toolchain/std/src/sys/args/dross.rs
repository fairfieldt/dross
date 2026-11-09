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
        // dross OsString uses the byte representation, including native child
        // startup's binary-safe arguments.
        args.push(unsafe { OsString::from_encoded_bytes_unchecked(bytes) });
    }
    Args::new(args)
}
