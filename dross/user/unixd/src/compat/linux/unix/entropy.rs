//! Native kernel entropy is a mechanism; Unix buffer and flag semantics live here.
pub fn fill(bytes: &mut [u8]) -> Result<(), super::Errno> {
    dross_rt::sys::random(bytes).map_err(|error| {
        if error == dross_abi::Error::ShouldWait {
            super::EAGAIN
        } else {
            super::EIO
        }
    })
}
