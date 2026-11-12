//! A firmware service driven to the point it publishes, without a phone.
//!
//! Nothing in `tests/` could do this before, for a reason worth stating: the
//! only constructor took a `Verified<S>`, and `Verified::verify` accepts one real
//! 3 MB firmware image by digest. So the file service, a TFTP transfer and the
//! publish condition - the parts of a WLFW run that are protocol rather than
//! pixels - had never been executed on a host, and every fault in them had only
//! appeared on a device. The asset here is synthetic and the seam that allows it
//! is test-only; `verify` stays exactly as strict for anything that ships.
//!
//! The scripted peer is deliberately not a modem model. It answers what the run
//! asks and nothing more, in the order a real modem's answers arrive, because
//! the point is to reach a publish and to keep the conditions that guard it
//! honest - not to re-derive the modem. Where a real device disagreed with this
//! peer, that is a bug in this file.
extern crate alloc;
pub use wcn3990::*;
#[path = "../src/discovery.rs"]
mod discovery;
#[path = "../src/wlan_asset.rs"]
mod wlan_asset;
use alloc::{vec, vec::Vec};
use discovery::Edge;
use std::collections::VecDeque;

/// The firmware image, as an immutable source the test owns.
#[derive(Clone)]
struct Asset(Vec<u8>);

/// # Safety
/// Cloning copies the same bytes and nothing else reads or writes them; the
/// contents behind a `Verified` cannot change while it exists.
unsafe impl wlan_asset::ImmutableSource for Asset {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read(&self, offset: u64, bytes: &mut [u8]) -> Result<()> {
        let start = offset as usize;
        let end = start.checked_add(bytes.len()).ok_or(Error::Range)?;
        if end > self.0.len() {
            return Err(Error::Range);
        }
        bytes.copy_from_slice(&self.0[start..end]);
        Ok(())
    }
}

/// The host file services, as a peer that is answered and finished.
///
/// A run publishes only when its services are drained, so the first fixture
/// needs a service that can be *asked* and can *say it is done* - and needs to
/// say it through the same calls a real one uses, so a bug in that protocol is
/// still a bug the test can have.
struct Services {
    bind: Option<u32>,
    asked: usize,
    sent: usize,
    drained: bool,
}

impl Services {
    fn new() -> Self {
        Self { bind: None, asked: 0, sent: 0, drained: true }
    }
}

impl file_service::Services for Services {
    fn bind(&mut self, node: u32) -> Result<()> {
        self.bind = Some(node);
        Ok(())
    }
    fn receive(&mut self, _local: u32, _peer: qrtr::Address, _request: &[u8]) -> Result<()> {
        self.asked += 1;
        Ok(())
    }
    fn poll(&mut self, _memory: &mut impl file_service::Memory) -> Result<Option<file_service::Reply>> {
        Ok(None)
    }
    fn sent(&mut self, _ticket: file_service::Ticket) -> Result<()> {
        self.sent += 1;
        Ok(())
    }
    fn drained(&self) -> bool {
        self.drained
    }
    fn quarantine(&mut self) {
        self.drained = false;
    }
}

/// The byte-level edge, with room the test controls. TX back-pressure is the
/// point of several of these tests, so it is a field, not a fault to be
/// simulated around.
#[derive(Default)]
struct Pipe {
    rx: VecDeque<u8>,
    tx: Vec<Vec<u8>>,
    /// Bytes the peer will still accept. `usize::MAX` is unlimited; a small
    /// number is a modem whose rx side is full, which is what a firmware
    /// transfer actually looks like from here.
    room: usize,
    notifications: usize,
    kicks: usize,
    /// The window the file service reads and writes through, in place of the
    /// kernel's scoped DMA. The same object is both the byte edge and the
    /// memory, exactly as the kernel's `Scoped` is: a run is handed one thing
    /// and asks it two questions, and a fixture that split them would not be
    /// testing the shape the real path has.
    dma: Vec<u8>,
}

impl Pipe {
    fn open() -> Self {
        Self { room: usize::MAX, dma: vec![0u8; 64 * 1024], ..Default::default() }
    }
}

impl Edge for Pipe {
    fn write(&mut self, b: &[u8]) -> Result<()> {
        if b.len() > self.room {
            return Err(Error::Busy);
        }
        self.room -= b.len();
        self.tx.push(b.to_vec());
        Ok(())
    }
    fn read_notification(&mut self) -> Result<()> {
        self.notifications += 1;
        Ok(())
    }
    fn available(&mut self) -> Result<usize> {
        Ok(self.rx.len())
    }
    fn peek(&mut self, o: usize, n: usize) -> Result<Vec<u8>> {
        if o + n > self.rx.len() {
            return Err(Error::Length);
        }
        Ok(self.rx.iter().skip(o).take(n).copied().collect())
    }
    fn consume(&mut self, n: usize) -> Result<()> {
        if n > self.rx.len() {
            return Err(Error::Length);
        }
        self.rx.drain(..n);
        Ok(())
    }
    fn kick(&mut self) -> Result<()> {
        self.kicks += 1;
        Ok(())
    }
}

impl file_service::Memory for Pipe {
    fn begin(&mut self) -> Result<()> {
        Ok(())
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> Result<()> {
        let end = offset.checked_add(out.len()).ok_or(Error::Range)?;
        if end > self.dma.len() {
            return Err(Error::Range);
        }
        out.copy_from_slice(&self.dma[offset..end]);
        Ok(())
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<()> {
        let end = offset.checked_add(bytes.len()).ok_or(Error::Range)?;
        if end > self.dma.len() {
            return Err(Error::Range);
        }
        self.dma[offset..end].copy_from_slice(bytes);
        Ok(())
    }
    fn end(&mut self) -> Result<()> {
        Ok(())
    }
}

/// A firmware image with the right shape for the layers above it: bytes the file
/// service can slice and TFTP can read a block out of, with no claim about the
/// modem's digest.
fn asset() -> Asset {
    Asset(vec![0x5a; 64 * 1024])
}

type Firmware = discovery::firmware::FirmwareDiscovery<Asset, Services>;

/// Builds the run that had never been built on a host.
///
/// Kept in one place because every test here is about what happens *after* this
/// returns, and because a second copy of it would be a second answer to the
/// question of what a run needs to start.
fn run() -> (Firmware, Pipe) {
    let verified = wlan_asset::Verified::assume_verified(asset());
    let firmware = discovery::firmware::FirmwareDiscovery::new(verified, Services::new()).expect("a run builds");
    (firmware, Pipe::open())
}

/// The type can be built and stepped at all - the thing no host test had ever
/// done. Asserts almost nothing about the modem and everything about the seam:
/// a run exists, it begins, and it asks for its channel through the same path a
/// phone uses.
#[test]
fn a_firmware_run_can_be_built_and_begun_without_a_phone() {
    let (mut firmware, mut pipe) = run();
    firmware.begin().expect("begin queues the open");
    // The first frame out is the GLINK open, before any QRTR meaning exists.
    firmware
        .poll(&mut pipe)
        .expect("the first step is not an error");
    assert!(!pipe.tx.is_empty(), "a begun run puts its channel open on the wire");
}
