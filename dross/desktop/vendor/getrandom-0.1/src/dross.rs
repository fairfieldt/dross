// Copyright 2026 Tom Fairfield. Licensed under MIT OR Apache-2.0.
use crate::Error;
pub fn getrandom_inner(bytes: &mut [u8]) -> Result<(), Error> {
    dross_rt::sys::random(bytes).map_err(|_| {
        Error::from(core::num::NonZeroU32::new(Error::CUSTOM_START).unwrap())
    })
}
