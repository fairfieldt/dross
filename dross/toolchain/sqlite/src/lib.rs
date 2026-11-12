//! SQLite's native capability VFS. Initialize before creating SQLite connections.
//!
//! The exact native libsqlite3-sys patch selects OS_OTHER while retaining real
//! pthread mutexes/workers. Each opened file owns one RPC reader and one server
//! lock owner; there is no Unix descriptor namespace.
#![cfg(target_os = "dross")]

mod locks;
mod paths;
mod vfs;

use dross_rt::protocol::filesystem::{Directory, FileError};
use std::fmt;
use std::path::PathBuf;

pub use libsqlite3_sys as ffi;

/// Paths name locations within `files`, never outside that delegated directory.
pub struct Config {
    pub files: Directory,
    pub working_directory: PathBuf,
    pub temporary_directory: PathBuf,
}

#[derive(Debug)]
pub enum InitError {
    AlreadyInitialized,
    InvalidPath,
    Files(FileError),
    Entropy(dross_rt::Error),
    NoWallClock,
    WrongSqliteConfiguration,
    Sqlite(i32),
}
impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native SQLite initialization failed: {self:?}")
    }
}
impl std::error::Error for InitError {}

/// Own a namespace and register the default VFS once, before SQLite use.
///
/// Missing authority and invalid paths fail before installation. The namespace
/// remains installed for process lifetime, including sqlite3_shutdown/reinit;
/// reconfiguration cannot race open connections or change filename identity.
pub fn initialize(config: Config) -> Result<(), InitError> {
    dross_c_runtime::link();
    vfs::initialize(config)
}

/// Enable real SQLite in-memory databases without delegating any file namespace.
/// Every filename operation still fails; configuration is fixed for process life.
/// Persistent profiles must use `initialize` with an explicit Directory instead.
pub fn initialize_ephemeral() -> Result<(), InitError> {
    dross_c_runtime::link();
    vfs::initialize_ephemeral()
}
