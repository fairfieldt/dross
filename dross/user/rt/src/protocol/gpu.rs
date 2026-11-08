//! gpud's connections (driver/shim/include/gpud_proto.h). A gpud channel serves one client; whoever holds one can
//! have gpud make another, for a program it starts, which gets it as `gpu` in its bootstrap message.
use crate::bootstrap::{Bootstrap, Builder};
use crate::deadline::{Deadline, Duration};
use crate::sys::{self, Handle};
use crate::Error;

/// gpud's CONNECT operation.
const CONNECT: u32 = 11;

/// A new connection to the gpud that `channel` reaches. gpud answers once it has brought the GPU up; a reply not
/// within ten seconds fails. Not on a channel that this process's own libgpud_drm.so uses.
pub fn connect(channel: Handle) -> Result<Handle, Error> {
    let mut request = [0u8; 8];
    request[..4].copy_from_slice(&CONNECT.to_le_bytes());
    sys::channel_write(channel, &request, &[])?;
    let mut reply = [0u8; 8];
    let mut handles = [Handle(0); 1];
    let deadline = Deadline::from_now(Duration::from_secs(10));
    let (n, nh) = sys::channel_read(channel, &mut reply, &mut handles, deadline.as_monotonic_ns())?;
    let status = i32::from_le_bytes(reply[..4].try_into().unwrap());
    match (n, nh, status) {
        (8, 1, 0) => Ok(handles[0]),
        (_, 1, _) => {
            let _ = sys::close(handles[0]);
            Err(Error::InvalidArgs)
        }
        _ => Err(Error::InvalidArgs),
    }
}

/// `child` with a connection of its own, as `gpu`, to each gpud that `parent` names `gpu`, in the same order.
pub fn connections(parent: &Bootstrap, mut child: Builder) -> Result<Builder, Error> {
    for (name, handle) in &parent.handles {
        if name == "gpu" {
            child = child.handle("gpu", connect(*handle)?);
        }
    }
    Ok(child)
}
