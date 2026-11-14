//! gpud's connections (driver/shim/include/gpud_proto.h). A gpud channel serves one client; whoever holds one can
//! have gpud make another, for a program it starts, which gets it as `gpu` in its bootstrap message.
use crate::bootstrap::{Bootstrap, Builder};
use crate::deadline::{Deadline, Duration};
use crate::sys::{self, Handle};
use crate::Error;
use alloc::vec::Vec;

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

/// The bootstrap name of a channel to the GPU service's factory, which a parent may give a child (a compositor)
/// so its driver can connect again if the service restarts. Not passed on by [`connections`].
pub const FACTORY: &str = "gpu-factory";
/// The bootstrap name of the Vulkan driver module a program is granted (toolchain/driver-module).
pub const VULKAN_DRIVER: &str = "vulkan-driver";
/// What a child gets of its parent's driver module: it can map and run it, and pass it on, never write it.
pub const DRIVER_RIGHTS: u32 = crate::abi::rights::READ | crate::abi::rights::EXECUTE | crate::abi::rights::MAP
    | crate::abi::rights::DUPLICATE | crate::abi::rights::TRANSFER;

/// `child` with a connection of its own, as `gpu`, to each gpud that `parent` names `gpu`, in the same order,
/// and the parent's `vulkan-driver` module, without write access.
pub fn connections(parent: &Bootstrap, child: Builder) -> Result<Builder, Error> {
    let close = |handle| { let _ = sys::close(handle); };
    let drivers = driver_handles(parent, |h| sys::dup(h, DRIVER_RIGHTS), close)?;
    let mut child = match renderers(parent, child) {
        Ok(child) => child,
        Err(error) => {
            for handle in drivers { close(handle); }
            return Err(error);
        }
    };
    for handle in drivers {
        child = child.handle(VULKAN_DRIVER, handle);
    }
    Ok(child)
}

/// [`connections`] without the driver module, for a parent that chooses the child's driver itself.
pub fn renderers(parent: &Bootstrap, mut child: Builder) -> Result<Builder, Error> {
    let close = |handle| { let _ = sys::close(handle); };
    for handle in connection_handles(parent, connect, close)? {
        child = child.handle("gpu", handle);
    }
    Ok(child)
}

/// For a parent that mints its child's renderer itself with [`connect`]: a copy of its `vulkan-driver` module for
/// the child, without write access, or none if it has none. The caller owns it until the child's bootstrap is sent.
pub fn driver(parent: &Bootstrap) -> Result<Option<Handle>, Error> {
    let close = |handle| { let _ = sys::close(handle); };
    let mut drivers = driver_handles(parent, |h| sys::dup(h, DRIVER_RIGHTS), close)?;
    if drivers.len() > 1 {
        for handle in drivers { close(handle); }
        return Err(Error::InvalidArgs);
    }
    Ok(drivers.pop())
}

fn driver_handles(
    parent: &Bootstrap,
    mut dup: impl FnMut(Handle) -> Result<Handle, Error>,
    mut close: impl FnMut(Handle),
) -> Result<Vec<Handle>, Error> {
    let mut fresh = Vec::new();
    for (_, handle) in parent.handles.iter().filter(|(name, _)| name == VULKAN_DRIVER) {
        match dup(*handle) {
            Ok(handle) => fresh.push(handle),
            Err(error) => {
                for handle in fresh { close(handle); }
                return Err(error);
            }
        }
    }
    Ok(fresh)
}

fn connection_handles(
    parent: &Bootstrap,
    mut connect: impl FnMut(Handle) -> Result<Handle, Error>,
    mut close: impl FnMut(Handle),
) -> Result<Vec<Handle>, Error> {
    let mut fresh = Vec::new();
    for (name, handle) in &parent.handles {
        if name == "gpu" {
            match connect(*handle) {
                Ok(handle) => fresh.push(handle),
                Err(error) => {
                    for handle in fresh { close(handle); }
                    return Err(error);
                }
            }
        }
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::String, vec};
    use core::cell::RefCell;

    fn parent() -> Bootstrap {
        Bootstrap {
            handles: vec![(String::from("gpu"), Handle(7)), (String::from("window"), Handle(9)),
                          (String::from("gpu"), Handle(8))],
            values: Vec::new(),
        }
    }

    #[test]
    fn partial_failure_closes_only_new_connections() {
        let closed = RefCell::new(Vec::new());
        let result = connection_handles(&parent(), |handle| {
            if handle == Handle(7) { Ok(Handle(100)) } else { Err(Error::PeerClosed) }
        }, |handle| closed.borrow_mut().push(handle));
        assert_eq!(result, Err(Error::PeerClosed));
        assert_eq!(*closed.borrow(), vec![Handle(100)]);
    }

    #[test]
    fn driver_modules_pass_on_and_close_on_failure() {
        let mut parent = parent();
        parent.handles.push((String::from(VULKAN_DRIVER), Handle(20)));
        assert_eq!(driver_handles(&parent, |h| Ok(Handle(h.0 + 100)), |_| panic!()), Ok(vec![Handle(120)]));
        assert_eq!(driver_handles(&Bootstrap { handles: Vec::new(), values: Vec::new() },
                                  |_| panic!(), |_| panic!()), Ok(vec![]));
        parent.handles.push((String::from(VULKAN_DRIVER), Handle(21)));
        let closed = RefCell::new(Vec::new());
        let result = driver_handles(&parent, |h| if h == Handle(20) { Ok(Handle(120)) } else { Err(Error::AccessDenied) },
                                    |h| closed.borrow_mut().push(h));
        assert_eq!(result, Err(Error::AccessDenied));
        assert_eq!(*closed.borrow(), vec![Handle(120)]);
    }

    #[test]
    fn success_returns_distinct_connections_in_parent_order() {
        let called = RefCell::new(Vec::new());
        let result = connection_handles(&parent(), |handle| {
            called.borrow_mut().push(handle);
            Ok(Handle(handle.0 + 100))
        }, |_| panic!("successful connections must remain owned by the child"));
        assert_eq!(result, Ok(vec![Handle(107), Handle(108)]));
        assert_eq!(*called.borrow(), vec![Handle(7), Handle(8)]);
    }
}
