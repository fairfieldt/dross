//! Trusted system supervisor's kernel-console aperture exclusion.
use crate::{Error, Handle, sys};
use dross_abi::framebuffer_io::{HOLD, RELEASE, Request, VERSION};

/// Retaining or dropping this value never reopens hardware access. Keep the
/// System-WRITE handle valid; owner death/lost tokens leave the gate closed.
#[must_use]
pub struct Hold {
    system: Handle,
    token: u64,
}
impl Hold {
    /// Drain kernel framebuffer writers before GPU shutdown or PCI D3.
    /// Same-owner retries return the same epoch; this is not a nested/refcounted
    /// lock. A single trusted coordinator serializes its use.
    pub fn acquire(system: Handle) -> Result<Self, Error> {
        let token = sys::system_framebuffer_io(
            system,
            &Request {
                version: VERSION,
                operation: HOLD,
                ..Request::default()
            },
        )?;
        if token == 0 {
            return Err(Error::InvalidArgs);
        }
        Ok(Self { system, token })
    }
    /// Receipt generation, not an independent permission or display proof.
    pub fn token(&self) -> u64 {
        self.token
    }
    /// The trusted coordinator must first have positive firmware-plane restore
    /// acknowledgement for this epoch, in addition to D0/BAR decode. GPU engine
    /// Resume or a native window's successful frame alone is insufficient.
    /// Kernel independently validates its retained PCI binding. On uncertainty,
    /// keep this hold through reset; errors return it without reopening access.
    pub fn release_after_firmware_restore(self) -> Result<(), (Error, Self)> {
        let request = Request {
            version: VERSION,
            operation: RELEASE,
            token: self.token,
            reserved: [0; 2],
        };
        match sys::system_framebuffer_io(self.system, &request) {
            Ok(0) => Ok(()),
            Ok(_) => Err((Error::InvalidArgs, self)),
            Err(error) => Err((error, self)),
        }
    }
}
