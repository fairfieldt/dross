//! fsd's block protocol, independent of the device behind it: a `Device` seen
//! through a `View` is the shared block server's device (`Viewed`), and the
//! server (dross_rt::protocol::block) answers INFO, READ, WRITE, FLUSH,
//! GENERATION and RESET. The transfer window is a CPU-only shared buffer that
//! INFO hands over.
use crate::Error as SdError;

pub const BLOCK_SIZE: usize = 512;
pub const WINDOW: usize = 64 << 10;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Bounds, ReadOnly, Io }
impl From<SdError> for Error {
    fn from(e: SdError) -> Self {
        match e { SdError::Bounds => Self::Bounds, SdError::ReadOnly => Self::ReadOnly, _ => Self::Io }
    }
}
/// Slices are whole blocks and fit the window. A device faults on an uncertain
/// write and fails later requests rather than retrying it.
pub trait Device {
    fn blocks(&self) -> u64;
    fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), Error>;
    fn flush(&mut self) -> Result<(), Error>;
}
/// A delegated part of a device: requests use LBAs relative to its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View { pub start: u64, pub blocks: u64 }
impl View {
    pub fn new(device_blocks: u64, view: Option<(u64, u64)>) -> Option<Self> {
        let (start, blocks) = view.unwrap_or((0, device_blocks));
        if blocks == 0 || start.checked_add(blocks).is_none_or(|end| end > device_blocks) { return None; }
        Some(Self { start, blocks })
    }
}
/// `device` as the client sees it: `view`'s blocks, from 0. The server has
/// checked each request against the view and the window before it gets here.
pub struct Viewed<'a, D: Device> { pub device: &'a mut D, pub view: View }
fn errno(result: Result<(), Error>) -> i64 {
    match result { Ok(()) => 0, Err(Error::Bounds) => -22, Err(Error::ReadOnly) => -30, Err(Error::Io) => -5 }
}
impl<D: Device> dross_rt::protocol::block::Device for Viewed<'_, D> {
    fn geometry(&mut self) -> Result<dross_rt::protocol::block::Geometry, i64> {
        Ok(dross_rt::protocol::block::Geometry { block_size: BLOCK_SIZE as u32, blocks: self.view.blocks })
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 { errno(self.device.read(self.view.start + lba, window)) }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 { errno(self.device.write(self.view.start + lba, window)) }
    fn flush(&mut self) -> i64 { errno(self.device.flush()) }
}
impl<H:crate::Host> Device for crate::Controller<H> {
    fn blocks(&self)->u64{self.blocks()}
    fn read(&mut self,lba:u64,out:&mut[u8])->Result<(),Error>{self.read_range(lba,out).map_err(Into::into)}
    fn write(&mut self,lba:u64,data:&[u8])->Result<(),Error>{self.write_range(lba,data).map_err(Into::into)}
    fn flush(&mut self)->Result<(),Error>{self.flush().map_err(Into::into)}
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use dross_rt::{Handle, protocol::block::{self as protocol, Server, Window}};
    use std::{vec, vec::Vec};
    #[derive(Default)]
    struct Mock { calls: Vec<(char, u64, usize)>, fail: Option<Error> }
    impl Device for Mock {
        fn blocks(&self) -> u64 { 1000 }
        fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> { self.calls.push(('r', lba, out.len())); self.fail.map_or(Ok(()), Err) }
        fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> { self.calls.push(('w', lba, data.len())); self.fail.map_or(Ok(()), Err) }
        fn flush(&mut self) -> Result<(), Error> { self.calls.push(('f', 0, 0)); self.fail.map_or(Ok(()), Err) }
    }
    fn rw(op: u8, lba: u64, count: u32) -> Vec<u8> {
        let mut r = vec![op]; r.extend_from_slice(&lba.to_le_bytes()); r.extend_from_slice(&count.to_le_bytes()); r
    }
    fn server(run: u64) -> Server {
        Server::of_run(Window { memory: Handle(0), bytes: vec![0; WINDOW].leak() }, run)
    }
    fn status(server: &mut Server, d: &mut Mock, view: View, req: &[u8]) -> i64 {
        i64::from_le_bytes(server.answer(&mut Viewed { device: d, view }, req).bytes()[..8].try_into().unwrap())
    }
    #[test]
    fn view_offsets_requests_and_bounds_them_before_the_device() {
        let view = View::new(1000, Some((100, 10))).unwrap();
        let mut d = Mock::default();
        let mut server = server(1);
        assert_eq!(status(&mut server, &mut d, view, &rw(1, 0, 2)), protocol::ESTALE, "before INFO");
        assert!(server.answer(&mut Viewed { device: &mut d, view }, &[protocol::INFO]).window());
        assert_eq!(status(&mut server, &mut d, view, &rw(1, 0, 2)), 0);
        assert_eq!(status(&mut server, &mut d, view, &rw(2, 9, 1)), 0);
        assert_eq!(status(&mut server, &mut d, view, &[3]), 0);
        assert_eq!(d.calls, [('r', 100, 1024), ('w', 109, 512), ('f', 0, 0)]);
        d.calls.clear();
        for bad in [rw(1, 9, 2), rw(2, 10, 1), rw(1, 0, 0), rw(2, u64::MAX, 2), rw(1, 0, 129), vec![9], vec![1, 2, 3], vec![]] {
            assert_eq!(status(&mut server, &mut d, view, &bad), -22);
        }
        assert!(d.calls.is_empty());
    }
    #[test]
    fn views_must_fit_and_errors_map_to_errnos() {
        assert_eq!(View::new(1000, None), Some(View { start: 0, blocks: 1000 }));
        assert_eq!(View::new(1000, Some((999, 2))), None);
        assert_eq!(View::new(1000, Some((0, 0))), None);
        assert_eq!(View::new(1000, Some((u64::MAX, 2))), None);
        let view = View::new(1000, None).unwrap();
        for (fail, code) in [(Error::ReadOnly, -30), (Error::Io, -5), (Error::Bounds, -22)] {
            let mut d = Mock { fail: Some(fail), ..Mock::default() };
            let mut server = Server::of_run(Window { memory: Handle(0), bytes: vec![0; WINDOW].leak() }, 1);
            // The client takes its window, as fsd does first.
            let _ = status(&mut server, &mut Mock::default(), view, &[protocol::INFO]);
            assert_eq!(status(&mut server, &mut d, view, &rw(2, 0, 1)), code);
        }
        let mut server = server(1);
        let answer = server.answer(&mut Viewed { device: &mut Mock::default(), view: View { start: 7, blocks: 9 } }, &[protocol::INFO]);
        let reply = answer.bytes();
        assert_eq!(reply[..8], [0; 8]);
        assert_eq!(u32::from_le_bytes(reply[8..12].try_into().unwrap()), 512);
        assert_eq!(u64::from_le_bytes(reply[12..].try_into().unwrap()), 9);
    }
    #[test]
    fn generation_is_the_runs_and_reset_sends_the_window_again() {
        let view = View::new(1000, None).unwrap();
        let mut d = Mock::default();
        let generation = |server: &mut Server, d: &mut Mock| {
            let answer = server.answer(&mut Viewed { device: d, view }, &[protocol::GENERATION]);
            u64::from_le_bytes(answer.bytes()[8..16].try_into().unwrap())
        };
        let (mut first, mut second) = (server(1), server(2));
        // GENERATION's number means the window the client holds: none before its INFO.
        assert_eq!(status(&mut first, &mut d, view, &[protocol::GENERATION]), protocol::ESTALE);
        assert!(first.answer(&mut Viewed { device: &mut d, view }, &[protocol::INFO]).window());
        assert!(second.answer(&mut Viewed { device: &mut d, view }, &[protocol::INFO]).window());
        assert_eq!(generation(&mut first, &mut d), 1 << 32 | 1);
        assert_eq!(generation(&mut second, &mut d), 2 << 32 | 1);
        let answer = first.answer(&mut Viewed { device: &mut d, view }, &protocol::reset_request(3));
        assert!(protocol::is_reset_reply(answer.bytes(), 3));
        assert_eq!(status(&mut first, &mut d, view, &rw(1, 0, 1)), protocol::ESTALE);
        assert!(first.answer(&mut Viewed { device: &mut d, view }, &[protocol::INFO]).window());
        assert!(d.calls.is_empty());
    }
}
