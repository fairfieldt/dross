//! Orderly power requests on a channel delegated by the machine's init.

use crate::{Error, Handle, owned::Channel, sys};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Restart,
    Bootloader,
    PowerOff,
}

impl Action {
    pub const fn encode(self) -> [u8; 4] {
        match self {
            Self::Restart => *b"rest",
            Self::Bootloader => *b"boot",
            Self::PowerOff => *b"poff",
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes {
            b"rest" => Some(Self::Restart),
            b"boot" => Some(Self::Bootloader),
            b"poff" => Some(Self::PowerOff),
            _ => None,
        }
    }

    /// A fresh reply channel belongs to each request. An accepted request is
    /// terminal for the session. Transport failure after send is uncertain.
    pub fn request(self, endpoint: Handle) -> Result<(), Error> {
        let (reply, receiver) = Channel::pair()?;
        sys::channel_write(endpoint, &self.encode(), &[receiver.as_handle().as_raw()])?;
        let _ = receiver.into_raw();
        let mut status = [0; 8];
        if sys::channel_read(reply.as_handle().as_raw(), &mut status, &mut [], sys::after_ms(240_000))? != (8, 0) {
            return Err(Error::InvalidArgs);
        }
        match i64::from_le_bytes(status) {
            0 => Ok(()),
            value => Err(Error::from_status(value).unwrap_or(Error::InvalidArgs)),
        }
    }
}
