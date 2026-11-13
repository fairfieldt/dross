//! Fixed discovery/configuration/poll operands, checked before handles, guard or device access.
use dross_abi::{Error, touch};
pub(super) fn arguments(a: [u64; 6]) -> Result<(u32, u32), Error> {
    if !matches!(a[1], touch::DISCOVER | touch::CONFIGURE | touch::POLL)
        || a[3..].iter().any(|&v| v != 0)
    {
        return Err(Error::InvalidArgs);
    }
    Ok((
        u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
        u32::try_from(a[2]).map_err(|_| Error::BadHandle)?,
    ))
}
