//! Private native Mesa client for an explicitly delegated AGX owner connection.
//! The owner supplies device data and retains hardware allocation custody.

#[cfg(any(target_os = "dross", test))]
mod client;
#[cfg(any(target_os = "dross", test))]
mod descriptors;
#[cfg(any(target_os = "dross", test))]
mod files;
#[cfg(target_os = "dross")]
mod ffi;
#[cfg(target_os = "dross")]
mod native;
#[cfg(target_os = "dross")]
pub use ffi::{hold_factory, initialize_channel};
#[cfg(any(target_os = "dross", test))]
pub mod timing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub i32);

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const TOO_BIG: Self = Self(7);
    pub const BAD_FD: Self = Self(9);
    pub const NO_MEMORY: Self = Self(12);
    pub const ACCESS: Self = Self(13);
    pub const FAULT: Self = Self(14);
    pub const BUSY: Self = Self(16);
    pub const NO_DEVICE: Self = Self(19);
    pub const INVALID: Self = Self(22);
    pub const TOO_MANY_FILES: Self = Self(24);
    pub const NOT_TTY: Self = Self(25);
    pub const ILLEGAL_SEEK: Self = Self(29);
    pub const PROTOCOL: Self = Self(71);
    pub const OVERFLOW: Self = Self(75);
    pub const UNSUPPORTED: Self = Self(95);
}

#[cfg(any(target_os = "dross", test))]
fn input_error(error: apple_agx_service::wire::Error) -> Error {
    use apple_agx_service::wire::Error as W;
    match error {
        W::NoMemory => Error::NO_MEMORY,
        W::TooLarge => Error::TOO_BIG,
        W::Unsupported => Error::UNSUPPORTED,
        W::Malformed | W::Attachment => Error::INVALID,
    }
}
