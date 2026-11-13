//! Qualcomm QMI location service (LOC, service 16) client: wire messages, the session flow,
//! NMEA sentences and orbit-data parts. Pure and bounded: no transport, clock or hardware authority.
#![no_std]
extern crate alloc;
pub mod ids;
pub mod messages;
pub mod nmea;
pub mod orbit;
pub mod session;
pub mod source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Wire(wcn3990::Error),
    Length,
    Malformed,
    Range,
    Checksum,
    Unsupported,
    Busy,
    Correlation,
    State,
}
pub type Result<T> = core::result::Result<T, Error>;
impl From<wcn3990::Error> for Error {
    fn from(e: wcn3990::Error) -> Self {
        Self::Wire(e)
    }
}
