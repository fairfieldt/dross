//! Native kernel entropy is a mechanism; Unix buffer and flag semantics live here.
pub fn fill(bytes: &mut [u8]) -> Result<(), super::Errno> {
    // The kernel gives at most a message's worth at a time, and Linux programs may ask for more.
    for chunk in bytes.chunks_mut(dross_abi::MSG_BYTES) {
        dross_rt::sys::random(chunk).map_err(|error| {
            if error == dross_abi::Error::ShouldWait {
                super::EAGAIN
            } else {
                super::EIO
            }
        })?;
    }
    Ok(())
}
