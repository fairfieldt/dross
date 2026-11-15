//! The SDM845 inter-processor transport, one implementation for every remote processor: SMEM (shared memory
//! items), SMP2P (state bits), GLINK over SMEM FIFOs, the QRTR router and QMI messages
//! (unified-architecture §3, "Qualcomm IPC"). Nothing here maps hardware or rings a doorbell: the caller supplies
//! the SMEM window ([`window::Window`]) and the doorbell ([`window::Doorbell`]). The kernel keeps only the SoC-global
//! pieces, the IPC doorbell register and the SMEM hardware lock (allocation).
//!
//! Users: the modem service (router owner and file servers), and the clients of its QRTR endpoint
//! ([`client`]): Wi-Fi firmware (WLFW, service 0x45) and location (service 16). The kernel's MSS session used
//! the same modules through `wcn3990`'s re-exports until its deletion.
#![no_std]
extern crate alloc;

pub mod client;
pub mod edge;
pub mod fifo;
pub mod fifo_edge;
pub mod glink;
pub mod glink_edge;
pub mod qmi;
pub mod qrtr;
pub mod router;
pub mod save;
pub mod smem;
pub mod smem_owner;
pub mod smp2p;
pub mod smp2p_host;
pub mod smp2p_volatile;
pub mod transport;
pub mod window;

#[cfg(test)]
mod router_tests;
#[cfg(test)]
mod smem_owner_tests;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Length,
    Unsupported,
    Malformed,
    Duplicate,
    Missing,
    Range,
    Busy,
    Uncertain,
    Correlation,
    Remote { result: u16, error: u16 },
}
pub type Result<T> = core::result::Result<T, Error>;

#[doc(hidden)]
pub fn le16(b: &[u8]) -> Result<u16> {
    Ok(u16::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
#[doc(hidden)]
pub fn le32(b: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
#[doc(hidden)]
pub fn le64(b: &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
