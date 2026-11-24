//! An app's side of the picker: its `picker` channel, one request at a time. `send` asks and returns at once, so a
//! program with a window of its own goes on drawing it; `answer` takes the reply when it comes. `open` and `save` do
//! both for a program that can wait.
use crate::{CANCEL, CANCELED, OK, OPEN, Reply, Request, SAVE};
use alloc::{string::String, vec::Vec};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, owned::OwnedHandle, sys};

/// What the user picked.
#[derive(Debug)]
pub enum Picked {
    /// The file: its name, and its endpoint (PROTOCOL_FILE; dross_rt::protocol::filesystem::File::new).
    File { name: String, file: OwnedHandle },
    /// The user canceled, or the launcher went away.
    Canceled,
}

pub struct Picker {
    channel: OwnedHandle,
    next: u64,
    /// The request waiting for its reply.
    asked: Option<u64>,
    cancel_sent: bool,
}

impl Picker {
    /// The bootstrap's `picker`, if the app has that reach.
    pub fn from_bootstrap(b: &Bootstrap) -> Option<Self> {
        // SAFETY: the bootstrap's handle, which only this uses.
        b.handle(crate::BOOTSTRAP).map(|handle| Self::new(unsafe { OwnedHandle::from_raw(handle) }))
    }

    pub fn new(channel: OwnedHandle) -> Self {
        Self { channel, next: sys::clock().max(1), asked: None, cancel_sent: false }
    }

    /// The channel, to wait on with the program's other handles.
    pub fn handle(&self) -> Handle {
        self.channel.as_handle().as_raw()
    }

    /// Asks for a file to open (`SAVE` false) or to save to, with any of these extensions (none for any), shown in
    /// `window`, a connection for a modal child of the app's window, which this gives away. Busy while a request is
    /// open.
    pub fn send(&mut self, save: Option<&str>, extensions: &[&str], window: Handle) -> Result<(), Error> {
        if self.asked.is_some() {
            let _ = sys::close(window);
            return Err(Error::Busy);
        }
        let id = self.next;
        self.next += 1;
        let request = Request {
            op: if save.is_some() { SAVE } else { OPEN },
            id,
            extensions: extensions.iter().map(|e| String::from(*e)).collect::<Vec<_>>(),
            name: String::from(save.unwrap_or("")),
        };
        if let Err(error) = sys::channel_write(self.channel.as_handle().as_raw(), &request.encode(), &[window]) {
            let _ = sys::close(window);
            return Err(error);
        }
        self.asked = Some(id);
        self.cancel_sent = false;
        Ok(())
    }

    /// Close only this client's pending chooser. Keep draining its reply: a
    /// selection may already be in flight and still owns its returned File.
    pub fn cancel(&mut self) -> Result<(), Error> {
        let Some(id) = self.asked else { return Ok(()) };
        if self.cancel_sent { return Ok(()); }
        let request = Request { op: CANCEL, id, extensions: Vec::new(), name: String::new() };
        sys::channel_write(self.channel.as_handle().as_raw(), &request.encode(), &[])?;
        self.cancel_sent = true;
        Ok(())
    }

    /// The reply to the open request, waiting until `until` (sys::clock time; 0 only looks). None while there is none
    /// yet. A launcher that went away has canceled it.
    pub fn answer(&mut self, until: u64) -> Option<Result<Picked, Error>> {
        let id = self.asked?;
        let mut bytes = [0u8; 16 + crate::MAX_NAME];
        let mut handles = [Handle(0); 1];
        loop {
            let (n, count) = match sys::channel_read(self.channel.as_handle().as_raw(), &mut bytes, &mut handles, until) {
                Ok(read) => read,
                Err(Error::TimedOut | Error::ShouldWait) => return None,
                Err(_) => {
                    self.asked = None;
                    return Some(Ok(Picked::Canceled));
                }
            };
            // SAFETY: handles the read just moved into this process.
            let file = (count == 1).then(|| unsafe { OwnedHandle::from_raw(handles[0]) });
            let Some(reply) = Reply::decode(&bytes[..n]) else { continue };
            if reply.id != id {
                continue;
            }
            self.asked = None;
            return Some(match (reply.status, file) {
                (OK, Some(file)) => Ok(Picked::File { name: reply.name, file }),
                (CANCELED, _) => Ok(Picked::Canceled),
                (crate::BAD_STATE, _) => Err(Error::Busy),
                (crate::UNAVAILABLE, _) => Err(Error::NotFound),
                _ => Err(Error::InvalidArgs),
            });
        }
    }

    /// A file to open, waiting for the user.
    pub fn open(&mut self, extensions: &[&str], window: Handle) -> Result<Picked, Error> {
        self.send(None, extensions, window)?;
        self.answer(u64::MAX).unwrap_or(Ok(Picked::Canceled))
    }

    /// A file to save to, starting from `name`, waiting for the user.
    pub fn save(&mut self, name: &str, extensions: &[&str], window: Handle) -> Result<Picked, Error> {
        self.send(Some(name), extensions, window)?;
        self.answer(u64::MAX).unwrap_or(Ok(Picked::Canceled))
    }
}
