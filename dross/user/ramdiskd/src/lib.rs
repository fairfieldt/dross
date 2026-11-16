//! A block device in memory behind the shared block server (dross_rt::protocol::block): the protocol usbd, virtiod
//! and nvmed serve and fsd reads (user/fsd/README.md, "Block channel"), so what is tested against this is tested
//! against the interface, not against RAM.
#![cfg_attr(not(test), no_std)]
use dross_rt::protocol::block::{Device, Geometry};

pub const BLOCK: u32 = 512;

/// The disk's bytes. The server has checked every request against its geometry and the window.
pub struct RamDisk<'a> {
    pub bytes: &'a mut [u8],
}

impl Device for RamDisk<'_> {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        Ok(Geometry { block_size: BLOCK, blocks: (self.bytes.len() / BLOCK as usize) as u64 })
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        let at = lba as usize * BLOCK as usize;
        window.copy_from_slice(&self.bytes[at..at + window.len()]);
        0
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        let at = lba as usize * BLOCK as usize;
        self.bytes[at..at + window.len()].copy_from_slice(window);
        0
    }
    /// Memory has nothing to flush to.
    fn flush(&mut self) -> i64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocks_move_between_the_window_and_the_disk_at_their_place() {
        let mut bytes = vec![0u8; 64 * 512];
        let mut disk = RamDisk { bytes: &mut bytes };
        assert_eq!(disk.geometry(), Ok(Geometry { block_size: 512, blocks: 64 }));
        let written: Vec<u8> = (0..1024).map(|i| i as u8 ^ 0x5a).collect();
        assert_eq!(disk.write(62, &written), 0);
        let mut window = vec![0xffu8; 1024];
        assert_eq!(disk.read(62, &mut window), 0);
        assert_eq!(window, written);
        assert_eq!(disk.flush(), 0);
        assert!(bytes[..62 * 512].iter().all(|b| *b == 0) && bytes[62 * 512..] == written[..]);
    }
}
