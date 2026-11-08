//! fsd's block protocol, independent of the device behind it. A request is
//! one byte, INFO=0 or FLUSH=3, or READ=1/WRITE=2 with a u64 LBA and u32 count.
//! The transfer window is a CPU-only shared buffer that INFO hands over.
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
/// READ/WRITE/FLUSH as the status fsd expects; INFO is the caller's, since it
/// transfers a handle. Bad lengths and ranges never reach the device.
pub fn request(device: &mut impl Device, view: View, window: &mut [u8], req: &[u8]) -> i64 {
    let result = match req {
        [3] => device.flush(),
        [op @ (1 | 2), rest @ ..] if rest.len() == 12 => {
            let lba = u64::from_le_bytes(rest[..8].try_into().unwrap());
            let count = u32::from_le_bytes(rest[8..12].try_into().unwrap()) as u64;
            if count == 0 || count > (window.len() / BLOCK_SIZE) as u64 || lba.checked_add(count).is_none_or(|end| end > view.blocks) {
                Err(Error::Bounds)
            } else {
                let bytes = &mut window[..count as usize * BLOCK_SIZE];
                if *op == 1 { device.read(view.start + lba, bytes) } else { device.write(view.start + lba, bytes) }
            }
        }
        _ => Err(Error::Bounds),
    };
    match result { Ok(()) => 0, Err(Error::Bounds) => -22, Err(Error::ReadOnly) => -30, Err(Error::Io) => -5 }
}
impl<H:crate::Host> Device for crate::Controller<H> {
    fn blocks(&self)->u64{self.blocks()}
    fn read(&mut self,lba:u64,out:&mut[u8])->Result<(),Error>{self.read_range(lba,out).map_err(Into::into)}
    fn write(&mut self,lba:u64,data:&[u8])->Result<(),Error>{self.write_range(lba,data).map_err(Into::into)}
    fn flush(&mut self)->Result<(),Error>{self.flush().map_err(Into::into)}
}
pub fn info(view: View) -> [u8; 20] {
    let mut reply = [0; 20];
    reply[8..12].copy_from_slice(&(BLOCK_SIZE as u32).to_le_bytes());
    reply[12..].copy_from_slice(&view.blocks.to_le_bytes());
    reply
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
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
    #[test]
    fn view_offsets_requests_and_bounds_them_before_the_device() {
        let view = View::new(1000, Some((100, 10))).unwrap();
        let mut window = vec![0; WINDOW];
        let mut d = Mock::default();
        assert_eq!(request(&mut d, view, &mut window, &rw(1, 0, 2)), 0);
        assert_eq!(request(&mut d, view, &mut window, &rw(2, 9, 1)), 0);
        assert_eq!(request(&mut d, view, &mut window, &[3]), 0);
        assert_eq!(d.calls, [('r', 100, 1024), ('w', 109, 512), ('f', 0, 0)]);
        d.calls.clear();
        for bad in [rw(1, 9, 2), rw(2, 10, 1), rw(1, 0, 0), rw(2, u64::MAX, 2), rw(1, 0, 129), vec![9], vec![1, 2, 3], vec![]] {
            assert_eq!(request(&mut d, view, &mut window, &bad), -22);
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
        let mut window = vec![0; WINDOW];
        for (fail, code) in [(Error::ReadOnly, -30), (Error::Io, -5), (Error::Bounds, -22)] {
            let mut d = Mock { fail: Some(fail), ..Mock::default() };
            assert_eq!(request(&mut d, view, &mut window, &rw(2, 0, 1)), code);
        }
        let reply = info(View { start: 7, blocks: 9 });
        assert_eq!(reply[..8], [0; 8]);
        assert_eq!(u32::from_le_bytes(reply[8..12].try_into().unwrap()), 512);
        assert_eq!(u64::from_le_bytes(reply[12..].try_into().unwrap()), 9);
    }
}
