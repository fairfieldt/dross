//! Preserve owned renderer custody across bootstrap MOVE and spawn failure.
use alloc::vec::Vec;
use dross_rt::{Error, Handle, bootstrap::Builder, owned::OwnedHandle, sys};

#[path = "session_spawn.rs"]
mod session_spawn;

impl session_spawn::Moved for OwnedHandle {
    fn commit(self) {
        let _ = self.into_raw();
    }
}

struct Native<'a> {
    image: Handle,
    name: &'a str,
    bootstrap: Option<Builder>,
}
impl session_spawn::Launch for Native<'_> {
    type Handle = OwnedHandle;
    type Error = Error;
    fn send(&mut self) -> Result<OwnedHandle, Error> {
        let raw = self.bootstrap.take().ok_or(Error::InvalidArgs)?.send()?;
        // SAFETY: Builder returned one uniquely owned bootstrap endpoint. It
        // remains untyped here; raw native spawn performs the actual check.
        Ok(unsafe { OwnedHandle::from_raw(raw) })
    }
    fn spawn(&mut self, bootstrap: &OwnedHandle) -> Result<OwnedHandle, Error> {
        let raw = sys::spawn(
            self.image,
            self.name,
            Some(bootstrap.as_handle().as_raw()),
            u64::MAX,
        )?;
        // SAFETY: successful native spawn returns one uniquely owned process;
        // keeping it untyped makes no extra object-type assertion.
        Ok(unsafe { OwnedHandle::from_raw(raw) })
    }
}

pub(super) fn native(
    image: Handle,
    name: &str,
    bootstrap: Builder,
    attachments: Vec<OwnedHandle>,
) -> Result<Handle, Error> {
    session_spawn::launch(
        &mut Native {
            image,
            name,
            bootstrap: Some(bootstrap),
        },
        attachments,
    )
    .map(OwnedHandle::into_raw)
}
