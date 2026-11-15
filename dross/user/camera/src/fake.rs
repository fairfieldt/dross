// SPDX-License-Identifier: GPL-2.0-or-later
//! A camera with no hardware: a moving gradient at 30 frames a second, for machines without a camera
//! and for tests of the service, its clients and the indicator.
use crate::{Controls, Error, FrameInfo, Mode, Result, server::Backend};
use alloc::{vec, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{Handle, sys};

const BUFFERS: usize = 3;
const PERIOD_NS: u64 = 33_333_333;

pub struct Fake {
    mode: Mode,
    buffers: Vec<(Handle, u64, u64)>,
    held: Option<u32>,
    sequence: u64,
    next: u64,
    pub starts: u32,
    pub stops: u32,
    pub controls: Controls,
}
impl Fake {
    pub fn new() -> Self {
        Self { mode: Mode::nv12(640, 480, 640, 30_000), buffers: Vec::new(), held: None, sequence: 0, next: 0, starts: 0, stops: 0, controls: Controls::default() }
    }
    pub fn streaming(&self) -> bool {
        !self.buffers.is_empty()
    }
    /// Luma: a horizontal ramp that moves four steps a frame. Chroma: neutral.
    pub fn fill(mode: &Mode, sequence: u64, frame: &mut [u8]) {
        let (stride, height) = (mode.stride as usize, mode.height as usize);
        for row in 0..height {
            for (column, value) in frame[row * stride..(row + 1) * stride].iter_mut().enumerate() {
                *value = (column as u64 + sequence * 4) as u8;
            }
        }
        frame[stride * height..].fill(128);
    }
}
impl Default for Fake {
    fn default() -> Self { Self::new() }
}
impl Backend for Fake {
    fn controls(&self) -> Controls { self.controls }
    fn set_controls(&mut self, controls: Controls) -> Result<Controls> {
        self.controls = controls;
        Ok(controls)
    }
    fn modes(&self) -> Vec<Mode> {
        vec![self.mode]
    }
    fn start(&mut self, mode: usize) -> Result<Vec<Handle>> {
        if mode != 0 || self.streaming() { return Err(Error::BadState); }
        let bytes = (self.mode.frame_bytes as u64).next_multiple_of(4096);
        let mut shared = Vec::new();
        for _ in 0..BUFFERS {
            let made = sys::mem_create(bytes, 0).and_then(|memory| Ok((memory, sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)?)))
                .and_then(|(memory, at)| Ok((memory, at, sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER)?)));
            match made {
                Ok((memory, at, copy)) => {
                    self.buffers.push((memory, at, bytes));
                    shared.push(copy);
                }
                Err(_) => {
                    for handle in shared { let _ = sys::close(handle); }
                    self.stop();
                    return Err(Error::Unavailable);
                }
            }
        }
        self.starts += 1;
        self.sequence = 0;
        self.next = sys::clock();
        Ok(shared)
    }
    fn take(&mut self) -> Option<FrameInfo> {
        let now = sys::clock();
        if !self.streaming() || self.held.is_some() || now < self.next { return None; }
        self.next = now + PERIOD_NS;
        self.sequence += 1;
        let buffer = (self.sequence % BUFFERS as u64) as u32;
        let (_, at, _) = self.buffers[buffer as usize];
        // SAFETY: this program's own writable mapping of the whole buffer.
        Self::fill(&self.mode, self.sequence, unsafe { core::slice::from_raw_parts_mut(at as *mut u8, self.mode.frame_bytes as usize) });
        self.held = Some(buffer);
        Some(FrameInfo { buffer, sequence: self.sequence, timestamp: now })
    }
    fn release(&mut self, buffer: u32) {
        if self.held == Some(buffer) { self.held = None; }
    }
    fn stop(&mut self) {
        if self.streaming() { self.stops += 1; }
        for (memory, at, bytes) in self.buffers.drain(..) {
            let _ = sys::vm_unmap(at, bytes);
            let _ = sys::close(memory);
        }
        self.held = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_are_a_moving_ramp_with_neutral_chroma() {
        let mode = Mode::nv12(16, 4, 16, 30_000);
        let mut frame = vec![0u8; mode.frame_bytes as usize];
        Fake::fill(&mode, 2, &mut frame);
        assert_eq!(&frame[..4], &[8, 9, 10, 11]);
        assert_eq!(frame[16 * 3 + 15], 23);
        assert!(frame[64..].iter().all(|&b| b == 128));
    }
}
