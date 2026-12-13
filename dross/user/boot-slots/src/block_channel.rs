//! The block protocol's client side (user/fsd/README.md, "Block channel"), for boot-update and boot-image.
use alloc::{format, string::String};
use dross_abi::vm;
use dross_rt::{Handle, sys};

use crate::BlockDevice;

/// The block protocol's client side (user/fsd/README.md, "Block channel").
pub struct Channel {
    channel: Handle,
    window: &'static mut [u8],
    pub block_bytes: usize,
    pub blocks: u64,
}

impl Channel {
    pub fn open(channel: Handle) -> Result<Channel, String> {
        // RESET first (dross_rt::protocol::block): init keeps this channel across this service's runs, so a provider
        // may hold an earlier run's answers and already count it informed, sending no window with INFO. A provider
        // without RESET answers it with a status alone, and the INFO below goes on as before.
        let nonce = sys::clock().max(1);
        let mut reset = [0u8; 9];
        reset[0] = 5;
        reset[1..].copy_from_slice(&nonce.to_le_bytes());
        sys::channel_write(channel, &reset, &[]).map_err(|e| format!("block RESET: {e:?}"))?;
        // Older answers come first, then RESET's. A status with no RESET reply after it is a provider without RESET.
        let mut wait = 120_000;
        loop {
            let mut answer = [0u8; 20];
            match sys::channel_read(channel, &mut answer, &mut [], sys::after_ms(wait)) {
                Ok((16, _)) if answer[..8] == *b"blkreset" && answer[8..16] == nonce.to_le_bytes() => break,
                Ok(_) => wait = 500,
                Err(dross_rt::Error::TimedOut) if wait == 500 => break,
                Err(e) => return Err(format!("block RESET reply: {e:?}")),
            }
        }
        let mut reply = [0u8; 20];
        let mut handles = [Handle(0); 1];
        sys::channel_write(channel, &[0], &[]).map_err(|e| format!("block INFO: {e:?}"))?;
        let (length, attached) = sys::channel_read(channel, &mut reply, &mut handles, sys::after_ms(120_000))
            .map_err(|e| format!("block INFO reply: {e:?}"))?;
        if length != 20 || attached != 1 || reply[..8] != [0; 8] {
            return Err(format!("block INFO: status {}", i64::from_le_bytes(reply[..8].try_into().unwrap())));
        }
        let size = sys::mem_size(handles[0]).map_err(|e| format!("window: {e:?}"))?;
        let at = sys::vm_map(handles[0], 0, size, 0, vm::READ | vm::WRITE).map_err(|e| format!("window: {e:?}"))?;
        Ok(Channel {
            channel,
            // SAFETY: a mapping of the window that stays for the life of the program.
            window: unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) },
            block_bytes: u32::from_le_bytes(reply[8..12].try_into().unwrap()) as usize,
            blocks: u64::from_le_bytes(reply[12..20].try_into().unwrap()),
        })
    }

    fn ask(&self, request: &[u8]) -> i64 {
        if sys::channel_write(self.channel, request, &[]).is_err() {
            return i64::MIN;
        }
        let mut reply = [0u8; 8];
        match sys::channel_read(self.channel, &mut reply, &mut [], sys::after_ms(120_000)) {
            Ok((8, _)) => i64::from_le_bytes(reply),
            _ => i64::MIN,
        }
    }

    fn io(&self, operation: u8, lba: u64, count: u32) -> i64 {
        let mut request = [0u8; 13];
        request[0] = operation;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..13].copy_from_slice(&count.to_le_bytes());
        self.ask(&request)
    }
}

impl BlockDevice for Channel {
    type Error = i64;
    fn block_bytes(&self) -> usize {
        self.block_bytes
    }
    fn blocks(&self) -> u64 {
        self.blocks
    }
    fn most_blocks(&self) -> u32 {
        (self.window.len() / self.block_bytes) as u32
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), i64> {
        let count = (buf.len() / self.block_bytes) as u32;
        match self.io(1, lba, count) {
            0 => {
                buf.copy_from_slice(&self.window[..buf.len()]);
                Ok(())
            }
            status => Err(status),
        }
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), i64> {
        self.window[..buf.len()].copy_from_slice(buf);
        match self.io(2, lba, (buf.len() / self.block_bytes) as u32) {
            0 => Ok(()),
            status => Err(status),
        }
    }
    fn flush(&mut self) -> Result<(), i64> {
        match self.ask(&[3]) {
            0 => Ok(()),
            status => Err(status),
        }
    }
}
