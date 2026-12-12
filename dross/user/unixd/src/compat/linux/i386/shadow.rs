//! Where the shared handlers find a program's structures in their own forms. A converted argument points into the
//! current call's scratch area (`Call::shadow`) at `BASE` and up, which no 32-bit address reaches: `read_user` and
//! `write_user` serve those addresses from the area, so a handler reads and writes the shared form as if it were the
//! program's memory. The area lives as long as the call, and remembers what a handler wrote, so that only what it
//! filled in goes back to the program.
use super::super::{EFAULT, Errno};
use alloc::vec::Vec;
use core::ops::Range;

/// Far above 4 GiB, so that no program's address with an offset a handler adds to it lands here.
pub const BASE: u64 = 1 << 40;

/// One call's scratch area.
#[derive(Default)]
pub struct Area {
    bytes: Vec<u8>,
    /// The ranges handlers wrote.
    written: Vec<Range<usize>>,
}
impl Area {
    fn put(&mut self, bytes: &[u8]) -> u64 {
        let at = self.bytes.len().next_multiple_of(8);
        self.bytes.resize(at, 0);
        self.bytes.extend_from_slice(bytes);
        BASE + at as u64
    }
    /// The bytes [offset, offset + length) of the area, if they are all in it.
    fn within(&self, at: u64, length: u64) -> Option<Range<usize>> {
        let offset = at.checked_sub(BASE)?;
        let end = offset.checked_add(length).filter(|&end| end <= self.bytes.len() as u64)?;
        Some(offset as usize..end as usize)
    }
    fn read(&self, at: u64, length: u64) -> Result<Vec<u8>, Errno> {
        self.within(at, length).map(|range| self.bytes[range].to_vec()).ok_or(EFAULT)
    }
    fn write(&mut self, at: u64, bytes: &[u8]) -> Result<(), Errno> {
        let range = self.within(at, bytes.len() as u64).ok_or(EFAULT)?;
        self.bytes[range.clone()].copy_from_slice(bytes);
        self.written.push(range);
        Ok(())
    }
    fn written(&self, at: u64, length: u64) -> bool {
        let Some(range) = self.within(at, length) else { return false };
        self.written.iter().any(|written| written.start < range.end && range.start < written.end)
    }
}

/// Adds `bytes` to the area, on an 8-byte boundary, and gives the address the handlers see them at.
pub fn put(bytes: &[u8]) -> u64 {
    crate::sched::current_call().shadow.lock().put(bytes)
}

/// `length` bytes at `at`, an address `put` gave.
pub fn get(at: u64, length: usize) -> Result<Vec<u8>, Errno> {
    crate::sched::current_call().shadow.lock().read(at, length as u64)
}

/// Whether a handler wrote any of the `length` bytes at `at`.
pub fn written(at: u64, length: usize) -> bool {
    crate::sched::current_call().shadow.lock().written(at, length as u64)
}

/// What `read_user` gives for an address in the area; `None` for any other.
pub fn read(at: u64, length: u64) -> Option<Result<Vec<u8>, Errno>> {
    (at >= BASE).then(|| get(at, length as usize))
}

/// What `write_user` does with an address in the area; `None` for any other.
pub fn write(at: u64, bytes: &[u8]) -> Option<Result<(), Errno>> {
    (at >= BASE).then(|| crate::sched::current_call().shadow.lock().write(at, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_whole_ranges_are_served_and_writes_are_remembered() {
        let mut area = Area::default();
        let first = area.put(&[1, 2, 3]);
        let second = area.put(&[0; 8]);
        assert_eq!((first, second), (BASE, BASE + 8));
        assert_eq!(area.read(first + 1, 2), Ok(alloc::vec![2, 3]));
        assert_eq!(area.read(second, 9), Err(EFAULT));
        assert_eq!(area.read(BASE - 1, 1), Err(EFAULT));
        assert!(!area.written(second, 8));
        assert_eq!(area.write(second + 4, &[9; 4]), Ok(()));
        assert!(area.written(second, 8) && !area.written(first, 3));
        assert_eq!(area.write(second + 6, &[0; 4]), Err(EFAULT));
    }
}
