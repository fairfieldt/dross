//! The byte stream a GLINK link runs over: one remote processor's pair of SMEM FIFOs, as the link's owner
//! reaches them. `fifo_edge::FifoEdge` is the one implementation over a mapped SMEM window; tests use fakes.
use crate::Result;
use alloc::vec::Vec;
/// Every successful write has published its head and kicked the fixed modem IPC.
/// Busy means nothing was published. Every other failure poisons this executor;
/// it must remain retained with its actual SMEM/epoch owner until reset.
pub trait Edge {
    fn write(&mut self, frame: &[u8]) -> Result<()>;
    fn read_notification(&mut self) -> Result<()>;
    fn available(&mut self) -> Result<usize>;
    fn peek(&mut self, offset: usize, bytes: usize) -> Result<Vec<u8>>;
    fn consume(&mut self, bytes: usize) -> Result<()>;
    fn kick(&mut self) -> Result<()>;
    /// Nanoseconds on a monotonic clock, for timing diagnostics only; nothing
    /// is decided on it. An edge without a clock reports 0.
    fn now(&self) -> u64 {
        0
    }
}
