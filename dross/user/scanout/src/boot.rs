//! A bounded reader for the display driver that owns the first visible frame.
//! Five and its VM receive an attenuated System handle for the log syscalls.
//! The rest of its read scope is SYSTEM_INFO, SYSTEM_MEMORY_INFO,
//! SYSTEM_CPU_TIME, TASK_NEXT, and SYSTEM_THREADS (which logs blocked threads).
//! System control operations require write authority.

use alloc::vec::Vec;
use bootinfo::splash::{FRAME_NS, Log};
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, sys};

extern crate alloc;

pub struct BootLog {
    source: Handle,
    cursor: u64,
    record: Vec<u8>,
    started: u64,
    due: u64,
    log: Log,
}

impl BootLog {
    pub fn source(boot: &Bootstrap) -> Option<Handle> {
        if dross_rt::service::Service::from(boot).start() != 1 {
            return None;
        }
        boot.handle("boot-log")
    }

    pub fn new(source: Handle) -> Self {
        let started = sys::clock();
        Self { source, cursor: 0, record: alloc::vec![0; 4096], started, due: started, log: Log::new() }
    }

    pub fn deadline(&self) -> u64 {
        self.due
    }

    pub fn update(&mut self, now: u64) -> Option<&Log> {
        if now < self.due {
            return None;
        }
        if now.saturating_sub(self.started) >= 15_000_000_000 {
            self.due = FOREVER;
            return None;
        }
        self.due = now + FRAME_NS;
        let max = dross_rt::abi::log_record::MAX_RECORD_BYTES;
        // Leave time for scanout requests even when many programs log at once.
        for _ in 0..16 {
            let size = self.record.len();
            match sys::log_read_record(self.source, &mut self.cursor, &mut self.record) {
                Ok(record) => self.log.push(record.text),
                Err(Error::OutOfRange) if size < max => {
                    if self.record.try_reserve_exact(max - size).is_err() {
                        self.due = FOREVER;
                        break;
                    }
                    self.record.resize(max, 0);
                }
                Err(Error::ShouldWait) => break,
                Err(_) => {
                    self.due = FOREVER;
                    break;
                }
            }
        }
        self.log.advance(now).then_some(&self.log)
    }
}

impl Drop for BootLog {
    fn drop(&mut self) {
        let _ = sys::close(self.source);
    }
}
