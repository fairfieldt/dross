//! A blocking client of `desktop/settings`, for Settings, the tray, the launcher and the `settings` command. One
//! request at a time; events that come while it waits for a reply are kept for `events`. A failed exchange retires
//! the client, and the program connects again.
use crate::wire::{self, Described, Message, op, status};
use alloc::{string::String, vec::Vec};
use dross_rt::{
    deadline::Deadline,
    owned::{self, OwnedHandle},
    sys,
};

/// The service settingsd registers with the broker.
pub const SERVICE: &str = "desktop/settings";

/// Why a request didn't do what it asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// settingsd has gone, or didn't answer in time: the client is retired.
    Unavailable,
    /// settingsd answered with this status.
    Status(i32),
}

pub struct Client {
    endpoint: Option<OwnedHandle>,
    next: u64,
    events: Vec<String>,
}

impl Client {
    pub fn new(endpoint: OwnedHandle) -> Self {
        Self { endpoint: Some(endpoint), next: 1, events: Vec::new() }
    }
    pub fn retired(&self) -> bool {
        self.endpoint.is_none()
    }
    /// The endpoint, to wait on with the program's other handles.
    pub fn handle(&self) -> Option<dross_rt::Handle> {
        self.endpoint.as_ref().map(|e| e.as_handle().as_raw())
    }

    fn call(&mut self, op: u32, body: &str, deadline: Deadline) -> Result<(i32, String), Error> {
        self.call_with_file(op,body,deadline,None)
    }

    /// Install the selected picture using only its open read capability.
    pub fn wallpaper(&mut self,file:OwnedHandle,deadline:Deadline)->Result<(),Error> {
        match self.call_with_file(op::WALLPAPER,"",deadline,Some(file))? {
            (status::DONE,_)=>Ok(()),(status,_)=>Err(Error::Status(status))
        }
    }

    fn call_with_file(&mut self,op:u32,body:&str,deadline:Deadline,file:Option<OwnedHandle>)->Result<(i32,String),Error>{
        let endpoint = self.endpoint.as_ref().ok_or(Error::Unavailable)?;
        let id = self.next;
        self.next += 1;
        let bytes = Message::request(op, id, body).encode();
        let attachment=file.as_ref().map(|f|f.as_handle().as_raw());
        loop {
            match sys::channel_write(endpoint.as_handle().as_raw(), &bytes, attachment.as_slice()) {
                Ok(()) => {core::mem::forget(file); break},
                Err(dross_rt::Error::ShouldWait) if !deadline.has_elapsed() => sys::yield_now(),
                Err(_) => return self.retire(),
            }
        }
        loop {
            let Some(endpoint) = self.endpoint.as_ref() else { return Err(Error::Unavailable) };
            let Ok(message) = owned::receive(endpoint.as_handle(), deadline) else { return self.retire() };
            match Message::decode(message.bytes(), message.handle_count()) {
                Some(m) if m.magic == *wire::EVENT => self.events.push(m.body),
                Some(m) if m.magic == *wire::REPLY && m.id == id => return Ok((m.word, m.body)),
                _ => return self.retire(),
            }
        }
    }
    fn retire<T>(&mut self) -> Result<T, Error> {
        self.endpoint = None;
        Err(Error::Unavailable)
    }
    fn done(&mut self, op: u32, body: &str, deadline: Deadline) -> Result<String, Error> {
        match self.call(op, body, deadline)? {
            (status::DONE, body) => Ok(body),
            (status, _) => Err(Error::Status(status)),
        }
    }

    /// The keys on this machine.
    pub fn describe(&mut self, deadline: Deadline) -> Result<Vec<Described>, Error> {
        self.done(op::DESCRIBE, "", deadline).map(|body| wire::described(&body))
    }
    pub fn get(&mut self, key: &str, deadline: Deadline) -> Result<String, Error> {
        self.done(op::GET, key, deadline)
    }
    /// Sets a key. Either way, the value now in force: on a refusal, what the control goes back to.
    pub fn set(&mut self, key: &str, value: &str, deadline: Deadline) -> (Result<(), Error>, Option<String>) {
        match self.call(op::SET, &alloc::format!("{key} {value}"), deadline) {
            Ok((status::DONE, now)) => (Ok(()), Some(now)),
            Ok((status, now)) => (Err(Error::Status(status)), (!now.is_empty()).then_some(now)),
            Err(error) => (Err(error), None),
        }
    }
    /// Returns a key to its default, or every key with `all`.
    pub fn reset(&mut self, key: &str, deadline: Deadline) -> Result<String, Error> {
        self.done(op::RESET, key, deadline)
    }
    /// Asks to be told of changes from now on: `events` has them.
    pub fn watch(&mut self, deadline: Deadline) -> Result<(), Error> {
        self.done(op::WATCH, "", deadline).map(|_| ())
    }
    /// The permission lines, `shell microphone allow`.
    pub fn grants(&mut self, deadline: Deadline) -> Result<Vec<String>, Error> {
        self.done(op::GRANTS, "", deadline).map(|body| body.lines().map(String::from).collect())
    }
    pub fn app_access(&mut self, program: &str, deadline: Deadline) -> Result<String, Error> {
        self.done(op::APP_ACCESS, program, deadline)
    }
    pub fn grant(&mut self, line: &str, deadline: Deadline) -> Result<(), Error> {
        self.done(op::GRANT, line, deadline).map(|_| ())
    }
    pub fn revoke(&mut self, line: &str, deadline: Deadline) -> Result<(), Error> {
        self.done(op::REVOKE, line, deadline).map(|_| ())
    }
    /// The changes told since last asked, as `KEY VALUE`, or `permissions`, reading any waiting without blocking.
    pub fn events(&mut self) -> Vec<String> {
        while let Some(endpoint) = self.endpoint.as_ref() {
            let mut bytes = [0u8; wire::HEADER_BYTES + wire::MAX_BODY];
            match sys::channel_read(endpoint.as_handle().as_raw(), &mut bytes, &mut [], 0) {
                Ok((n, 0)) => match Message::decode(&bytes[..n], 0) {
                    Some(m) if m.magic == *wire::EVENT => self.events.push(m.body),
                    _ => {}
                },
                Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                _ => {
                    self.endpoint = None;
                }
            }
        }
        core::mem::take(&mut self.events)
    }
}
