// SPDX-License-Identifier: GPL-2.0-only
//! Direct calls into the frozen RT. No close, retry, mapping or MMIO operation.
use crate::{Fault, Ops};
use dross_rt::{Error, Handle, abi, sys};
pub struct Native;
impl Ops for Native {
    fn clock(&mut self) -> Result<u64, Error> {
        sys::raw(abi::sys::CLOCK, [0; 6])
    }
    fn info(&mut self, h: u32) -> Result<[u64; 6], Error> {
        let mut i = [0; 6];
        sys::raw(
            abi::sys::OBJECT_INFO,
            [h as u64, i.as_mut_ptr() as u64, 0, 0, 0, 0],
        )?;
        Ok(i)
    }
    fn claim(&mut self, h: u32) -> Result<u64, Error> {
        sys::sio_admac_deny_claim(Handle(h))
    }
    fn advance(&mut self, h: u32, e: u64) -> Result<u64, Error> {
        sys::sio_admac_deny_advance(Handle(h), e)
    }
    fn query(&mut self, h: u32, e: u64) -> Result<abi::sio_admac_deny::Snapshot, Error> {
        sys::sio_admac_deny_query(Handle(h), e)
    }
    fn ready(&mut self, h: u32, bytes: &[u8]) -> Result<(), Error> {
        sys::channel_write(Handle(h), bytes, &[])
    }
}
pub struct Capture {
    pub bytes: [u8; abi::MSG_BYTES],
    pub handles: [Handle; abi::MSG_HANDLES],
    pub nb: usize,
    pub nh: usize,
}
impl Capture {
    pub fn read(channel: Handle) -> Result<Self, Fault> {
        let mut io = Native;
        let before = io.clock().map_err(Fault::Kernel)?;
        if before == 0 {
            return Err(Fault::Clock);
        }
        let deadline = before.checked_add(500_000_000).ok_or(Fault::Clock)?;
        let mut r = Self {
            bytes: [0; abi::MSG_BYTES],
            handles: [Handle(0); abi::MSG_HANDLES],
            nb: 0,
            nh: 0,
        };
        (r.nb, r.nh) = sys::channel_read(channel, &mut r.bytes, &mut r.handles, deadline)
            .map_err(Fault::Kernel)?;
        let after = io.clock().map_err(Fault::Kernel)?;
        if after < before {
            return Err(Fault::Clock);
        }
        if after >= deadline {
            return Err(Fault::Late);
        }
        if r.nb > r.bytes.len() || r.nh > r.handles.len() {
            return Err(Fault::Bootstrap);
        }
        Ok(r)
    }
    pub fn ids(&self) -> [u32; abi::MSG_HANDLES] {
        core::array::from_fn(|i| self.handles[i].0)
    }
}
