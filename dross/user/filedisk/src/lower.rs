//! filedisk's block client: the whole disk, from the block server below it (atad on the VAIO, ramdiskd in tests), on
//! the block channel (dross_rt::protocol::block). The one part of the library that makes system calls.
//!
//! One request is outstanding at a time, and each is answered before the next is sent. A run starts by sending RESET
//! (an earlier run of filedisk may have left requests or answers on the channel init keeps open), so the provider's
//! next INFO carries its window; then GENERATION, which confirms that window as the provider's current one. Nothing is
//! written until it has: a provider's run that has gone would otherwise take the bytes of a window nobody reads.
//!
//! An ESTALE answer means the provider's run has gone. The request is not retried here: the service reconnects
//! (`reconnect`), checks that the disk is the one it mapped, and sends the request again itself.
use crate::{Disk, Refusal, SECTOR, io};
use dross_rt::abi::vm;
use dross_rt::protocol::block::{ESTALE, FLUSH, GENERATION, INFO, READ, WRITE, is_reset_reply, reset_request};
use dross_rt::{Handle, println, sys};

pub const EIO: i64 = -5;
pub const ENODEV: i64 = -19;
pub const EROFS: i64 = -30;

pub struct Lower {
    channel: Handle,
    window: &'static mut [u8],
    memory: Handle,
    blocks: u64,
    /// GENERATION's answer for the window held: none, and nothing is written.
    generation: Option<u64>,
    /// The provider answered ESTALE: its run has gone, and nothing more is sent until `reconnect`.
    stale: bool,
}

/// Drops every message waiting; true if one was an unasked ESTALE (a provider run that started after a crash).
fn strays(channel: Handle) -> bool {
    let mut stale = false;
    let mut reply = [0u8; 32];
    let mut handles = [Handle(0); 1];
    while let Ok((n, nh)) = sys::channel_read(channel, &mut reply, &mut handles, 0) {
        handles[..nh].iter().for_each(|&h| { let _ = sys::close(h); });
        stale |= n == 8 && i64::from_le_bytes(reply[..8].try_into().unwrap()) == ESTALE;
    }
    stale
}

/// RESET with a nonce, dropping everything up to its answer. False if none came within 5 s.
fn resync(channel: Handle) -> bool {
    let nonce = sys::clock() ^ 0x6669_6c65_6469_736b;
    if sys::channel_write(channel, &reset_request(nonce), &[]).is_err() {
        return false;
    }
    let deadline = sys::after_ms(5_000);
    let mut reply = [0u8; 32];
    let mut handles = [Handle(0); 1];
    while let Ok((n, nh)) = sys::channel_read(channel, &mut reply, &mut handles, deadline) {
        handles[..nh].iter().for_each(|&h| { let _ = sys::close(h); });
        if is_reset_reply(&reply[..n], nonce) {
            return true;
        }
    }
    false
}

/// One answer: waits in slices of 5 s, saying so, as a provider that never answers would otherwise hang silently.
fn answer(channel: Handle, reply: &mut [u8], handles: &mut [Handle]) -> Result<(usize, usize), i64> {
    let mut waited = 0;
    loop {
        match sys::channel_read(channel, reply, handles, sys::after_ms(5_000)) {
            Ok(read) => return Ok(read),
            Err(dross_rt::Error::TimedOut) => {
                waited += 5;
                println!("filedisk: waiting {waited} s for the disk's provider to answer");
            }
            Err(_) => return Err(EIO),
        }
    }
}

fn map_window(memory: Handle) -> Result<&'static mut [u8], i64> {
    let size = sys::mem_size(memory).map_err(|_| EIO)?;
    let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map_err(|_| -12)?;
    // SAFETY: a mapping of the provider's window, kept until `reconnect` replaces it; this program touches it only
    // between a request and its answer, which the provider has given.
    Ok(unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) })
}

/// INFO: the block size and count, and the window if the provider sent one. A disk driver may still be looking for
/// its disk (-19): asked again for 10 s.
fn info(channel: Handle) -> Result<(u32, u64, Option<Handle>), i64> {
    for _ in 0..50 {
        sys::channel_write(channel, &[INFO], &[]).map_err(|_| EIO)?;
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        let (n, nh) = loop {
            let (n, nh) = answer(channel, &mut reply, &mut handles)?;
            // Only an unasked ESTALE (a provider run that began after a crash) can come before INFO's answer.
            if n == 8 && nh == 0 && i64::from_le_bytes(reply[..8].try_into().unwrap()) == ESTALE {
                continue;
            }
            break (n, nh);
        };
        let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
        if status == ENODEV {
            handles[..nh].iter().for_each(|&h| { let _ = sys::close(h); });
            let _ = sys::notify_wait(sys::notify_create().map_err(|_| EIO)?, sys::after_ms(200));
            continue;
        }
        if status < 0 || n < 20 || nh > 1 {
            handles[..nh].iter().for_each(|&h| { let _ = sys::close(h); });
            return Err(if status < 0 { status } else { EIO });
        }
        let block_size = u32::from_le_bytes(reply[8..12].try_into().unwrap());
        let blocks = u64::from_le_bytes(reply[12..20].try_into().unwrap());
        return Ok((block_size, blocks, (nh == 1).then_some(handles[0])));
    }
    Err(ENODEV)
}

impl Lower {
    /// The disk on `channel`: RESET, INFO (with the provider's window) and GENERATION. The disk must have 512-byte
    /// blocks.
    pub fn open(channel: Handle) -> Result<Lower, Refusal> {
        if !resync(channel) {
            println!("filedisk: the disk's provider did not answer RESET within 5 s; asking for its window as before");
        }
        let (block_size, blocks, memory) = info(channel).map_err(Refusal::NoDisk)?;
        let memory = memory.ok_or(Refusal::NoDisk(EIO))?;
        if block_size as usize != SECTOR {
            let _ = sys::close(memory);
            return Err(Refusal::BlockSize(block_size));
        }
        let window = map_window(memory).map_err(Refusal::NoDisk)?;
        let mut lower = Lower { channel, window, memory, blocks, generation: None, stale: false };
        lower.generation = lower.ask_generation();
        Ok(lower)
    }
    pub fn blocks(&self) -> u64 {
        self.blocks
    }
    /// GENERATION for the window held: a write needs it.
    pub fn generation(&self) -> Option<u64> {
        self.generation
    }
    pub fn stale(&self) -> bool {
        self.stale
    }
    fn ask_generation(&mut self) -> Option<u64> {
        sys::channel_write(self.channel, &[GENERATION], &[]).ok()?;
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        loop {
            let (n, nh) = answer(self.channel, &mut reply, &mut handles).ok()?;
            handles[..nh].iter().for_each(|&h| { let _ = sys::close(h); });
            let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
            match (n, nh) {
                (16, 0) if status == 0 => return Some(u64::from_le_bytes(reply[8..16].try_into().unwrap())),
                (8, 0) => {
                    self.stale |= status == ESTALE;
                    return None;
                }
                // A late answer to an INFO: dropped.
                _ => {}
            }
        }
    }
    /// A new run of the provider: RESET, INFO, and its window if it sent a new one (a run that took the last one's
    /// over sends none, and the one held stays its window), then GENERATION. The disk must be the same size. Returns
    /// the generations before and after: their low halves differ if the provider has a different disk.
    pub fn reconnect(&mut self) -> Result<(Option<u64>, Option<u64>), i64> {
        let before = self.generation.take();
        if !resync(self.channel) {
            println!("filedisk: the disk's provider did not answer RESET within 5 s");
        }
        let (block_size, blocks, memory) = info(self.channel)?;
        if block_size as usize != SECTOR || blocks != self.blocks {
            if let Some(memory) = memory {
                let _ = sys::close(memory);
            }
            println!("filedisk: the disk's provider came back with {blocks} blocks of {block_size} bytes, not {} of 512",
                self.blocks);
            return Err(ENODEV);
        }
        if let Some(memory) = memory {
            let window = map_window(memory)?;
            let old = core::mem::replace(&mut self.window, window);
            let _ = sys::vm_unmap(old.as_ptr() as u64, old.len() as u64);
            let _ = sys::close(core::mem::replace(&mut self.memory, memory));
        }
        self.stale = false;
        self.generation = self.ask_generation();
        Ok((before, self.generation))
    }
    /// One READ, WRITE or FLUSH, and its status.
    fn request(&mut self, op: u8, lba: u64, count: u32) -> Result<(), i64> {
        if self.stale || strays(self.channel) {
            self.stale = true;
            return Err(ESTALE);
        }
        let mut request = [0u8; 13];
        request[0] = op;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..].copy_from_slice(&count.to_le_bytes());
        let request = if op == FLUSH { &request[..1] } else { &request[..] };
        sys::channel_write(self.channel, request, &[]).map_err(|_| EIO)?;
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        loop {
            let (n, nh) = answer(self.channel, &mut reply, &mut handles)?;
            handles[..nh].iter().for_each(|&h| { let _ = sys::close(h); });
            if n == 8 && nh == 0 {
                let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
                self.stale |= status == ESTALE;
                return if status < 0 { Err(status) } else { Ok(()) };
            }
            println!("filedisk: a stray answer of {n} bytes from the disk's provider: dropped");
        }
    }
    fn sectors_per_window(&self) -> u64 {
        (self.window.len() / SECTOR) as u64
    }
    pub fn flush(&mut self) -> Result<(), i64> {
        self.request(FLUSH, 0, 0)
    }
}

impl io::Lower for Lower {
    fn read(&mut self, mut sector: u64, buf: &mut [u8]) -> Result<(), i64> {
        for chunk in buf.chunks_mut(self.sectors_per_window() as usize * SECTOR) {
            let count = (chunk.len() / SECTOR) as u64;
            if sector.checked_add(count).is_none_or(|end| end > self.blocks) {
                return Err(-22);
            }
            self.request(READ, sector, count as u32)?;
            chunk.copy_from_slice(&self.window[..chunk.len()]);
            sector += count;
        }
        Ok(())
    }
    fn write(&mut self, mut sector: u64, buf: &[u8]) -> Result<(), i64> {
        if self.generation.is_none() {
            return Err(EROFS);
        }
        for chunk in buf.chunks(self.sectors_per_window() as usize * SECTOR) {
            let count = (chunk.len() / SECTOR) as u64;
            if sector.checked_add(count).is_none_or(|end| end > self.blocks) {
                return Err(-22);
            }
            self.window[..chunk.len()].copy_from_slice(chunk);
            self.request(WRITE, sector, count as u32)?;
            sector += count;
        }
        Ok(())
    }
}

impl Disk for Lower {
    fn sectors(&self) -> u64 {
        self.blocks
    }
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), Refusal> {
        io::Lower::read(self, sector, buf).map_err(|status| Refusal::Read { sector, status })
    }
}
