//! Dross channel adapter. Native programs receive only pre-created capabilities;
//! this crate neither enumerates devices nor alters the boot supervisor.
#![no_std]
extern crate alloc;
pub mod scanout;
pub mod present;
pub mod session_check;
pub mod session_finish;
pub mod trace;
pub mod window;
pub mod windowd;

use dross_rt::{Error, Handle, sys};

pub fn read(ch: Handle, bytes: &mut [u8], deadline: u64) -> Result<usize, Error> {
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) = sys::channel_read(ch, bytes, &mut handles, deadline)?;
    for &h in &handles[..nh] {
        let _ = sys::close(h);
    }
    if nh != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(n)
}
pub fn idle(error: Error) -> bool {
    matches!(error, Error::ShouldWait | Error::TimedOut)
}
