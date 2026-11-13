//! No process can be created through Gaol's current Dross path/profile API.

use sandbox::Command;
use std::io;

pub(crate) fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Gaol requires a delegated native image and process policy on Dross",
    )
}

/// An uninhabited representation, not a fabricated PID or native handle.
pub enum Process {}

impl Process {
    pub fn wait(&self) -> io::Result<ExitStatus> {
        match *self {}
    }
}

pub enum ExitStatus {}

impl ExitStatus {
    pub fn success(&self) -> bool {
        match *self {}
    }
}

pub fn exec(_command: &Command) -> io::Error {
    unsupported()
}

pub fn spawn(_command: &Command) -> io::Result<Process> {
    Err(unsupported())
}
