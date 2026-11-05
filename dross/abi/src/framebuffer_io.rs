//! Privileged kernel-console aperture exclusion, independent of S3 authority.
use crate::Error;

pub const VERSION: u32 = 1;
pub const HOLD: u32 = 0;
pub const RELEASE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub version: u32,
    pub operation: u32,
    pub token: u64,
    pub reserved: [u64; 2],
}
impl Request {
    pub const BYTES: usize = 32;
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != Self::BYTES {
            return Err(Error::InvalidArgs);
        }
        let d = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let q = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let request = Self {
            version: d(0),
            operation: d(4),
            token: q(8),
            reserved: [q(16), q(24)],
        };
        request.validate()?;
        Ok(request)
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != VERSION
            || self.operation > RELEASE
            || self.reserved != [0; 2]
            || (self.operation == HOLD && self.token != 0)
            || (self.operation == RELEASE && self.token == 0)
        {
            return Err(Error::InvalidArgs);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_layout_and_reserved_fields_fail_closed() {
        assert_eq!(core::mem::size_of::<Request>(), Request::BYTES);
        let mut request = Request {
            version: VERSION,
            ..Request::default()
        };
        assert_eq!(request.validate(), Ok(()));
        request.token = 1;
        assert_eq!(request.validate(), Err(Error::InvalidArgs));
        request.operation = RELEASE;
        assert_eq!(request.validate(), Ok(()));
        request.reserved[1] = 1;
        assert_eq!(request.validate(), Err(Error::InvalidArgs));
        assert_eq!(Request::decode(&[0; 31]), Err(Error::InvalidArgs));
        assert_eq!(Request::decode(&[0; 32]), Err(Error::InvalidArgs));
    }
}
