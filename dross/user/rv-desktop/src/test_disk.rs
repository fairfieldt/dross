//! A disk in memory, from a bundle's `test-disk` and `fsd` modules, for a check under QEMU of a program that saves. There's no driver here
//! for a disk of the desktop's own yet, so programs have no files without this. What's written lasts as long as this boot.
use alloc::vec::Vec;
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Builder},
    println, sys, thread,
};
use rv_storage::{
    block::{self, BLOCK_SIZE, Device},
    native::BlockService,
};

struct Memory {
    bytes: Vec<u8>,
    written: u64,
}
impl Device for Memory {
    fn blocks(&self) -> u64 {
        (self.bytes.len() / BLOCK_SIZE) as u64
    }
    fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), block::Error> {
        let at = lba as usize * BLOCK_SIZE;
        out.copy_from_slice(self.bytes.get(at..at + out.len()).ok_or(block::Error::Bounds)?);
        Ok(())
    }
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), block::Error> {
        let at = lba as usize * BLOCK_SIZE;
        self.bytes.get_mut(at..at + data.len()).ok_or(block::Error::Bounds)?.copy_from_slice(data);
        self.written += (data.len() / BLOCK_SIZE) as u64;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), block::Error> {
        println!("rv-desktop: test disk flushed, {} blocks written so far", self.written);
        Ok(())
    }
}

/// Starts it, if the bundle has what it takes, and returns the directory fsd serves.
pub fn start(b: &bootstrap::Bootstrap) -> Option<Handle> {
    let (fsd, image) = (b.handle("module/fsd")?, b.handle("module/test-disk")?);
    let length = sys::mem_size(image).ok()? as usize;
    let at = sys::vm_map(image, 0, length as u64, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: the mapping just made, of this length, which nothing else writes.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, length) }.to_vec();
    sys::vm_unmap(at, length as u64).ok()?;
    let (ours, block) = sys::channel_create().ok()?;
    let (files, directory) = sys::channel_create().ok()?;
    let notify = sys::notify_create().ok()?;
    sys::channel_bind(ours, notify, 1).ok()?;
    let mut service = BlockService::new(Memory { bytes, written: 0 }, ours, None).ok()?;
    let seed = Builder::default()
        .handle("block", block)
        .handle("files", directory)
        .value("writable", "1")
        .value("epoch", b.value("boot-epoch").unwrap_or("0"));
    let server = bootstrap::spawn(fsd, "fsd", seed, u64::MAX).ok()?;
    sys::close(server).ok()?;
    let started = thread::spawn_with(thread::Options::default(), move || {
        loop {
            match service.poll() {
                Ok(true) => {}
                Ok(false) => {
                    let _ = sys::notify_wait(notify, sys::after_ms(1000));
                }
                Err(Error::PeerClosed) => return,
                Err(error) => {
                    println!("rv-desktop: test disk: {error:?}");
                    return;
                }
            }
        }
    });
    started.is_ok().then_some(files)
}
