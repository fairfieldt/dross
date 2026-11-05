//! System-WRITE-only console aperture exclusion, never S3 restoration authority.
use crate::{framebuffer_io_state::Release, log, process::Process};
use alloc::sync::Arc;
use dross_abi::{
    Error,
    framebuffer_io::{HOLD, RELEASE, Request},
};

pub fn request(owner: &Arc<Process>, request: Request) -> Result<u64, Error> {
    request.validate()?;
    let _idle = crate::pm::try_idle()?;
    match request.operation {
        HOLD => {
            #[cfg(feature = "framebuffer-io-test")]
            log::audit_busy_hold(owner);
            log::framebuffer_hold(owner)
        }
        RELEASE => {
            if log::framebuffer_release_authorized(owner, request.token)? == Release::Replay {
                return Ok(0);
            }
            crate::pm::validate_framebuffer_release()?;
            log::framebuffer_release(owner, request.token)?;
            Ok(0)
        }
        _ => Err(Error::InvalidArgs),
    }
}
