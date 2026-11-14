// SPDX-License-Identifier: GPL-2.0-or-later
//! Client for a camera connection from the broker's `camera` (or `camera/status`, which only answers
//! `status`). One request at a time; a failed or malformed exchange retires the client.
use crate::{Controls, Error, FrameInfo, Mode, Result, Status, wire::{Reply, ReplyPacket, Request, RequestPacket, decode_reply, encode_request}};
use alloc::vec::Vec;
use dross_abi::vm;
use dross_rt::{Handle, deadline::Deadline, owned::OwnedHandle, sys};

/// A running stream's mode and its frame buffers, mapped read-only.
pub struct Stream {
    pub mode: Mode,
    buffers: Vec<(Handle, u64, u64)>,
}
impl Stream {
    /// The frame's bytes: luma rows, then interleaved chroma rows. The camera writes this buffer again
    /// after the next `frame` call, so copy what must outlive it.
    pub fn pixels(&self, frame: &FrameInfo) -> Option<&[u8]> {
        let &(_, at, _) = self.buffers.get(frame.buffer as usize)?;
        // SAFETY: mapped in `start` for at least `frame_bytes`, until this Stream drops.
        Some(unsafe { core::slice::from_raw_parts(at as *const u8, self.mode.frame_bytes as usize) })
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        for &(handle, at, bytes) in &self.buffers {
            let _ = sys::vm_unmap(at, bytes);
            let _ = sys::close(handle);
        }
    }
}

pub struct Camera {
    endpoint: Option<OwnedHandle>,
    next_id: u64,
}
impl Camera {
    pub fn new(endpoint: OwnedHandle) -> Self {
        Self { endpoint: Some(endpoint), next_id: 1 }
    }
    /// A failed exchange closed the connection.
    pub fn retired(&self) -> bool {
        self.endpoint.is_none()
    }
    fn call(&mut self, request: Request, deadline: Deadline) -> Result<(Reply, Vec<Handle>)> {
        let endpoint = self.endpoint.as_ref().ok_or(Error::Unavailable)?.as_handle().as_raw();
        let id = self.next_id;
        self.next_id += 1;
        let bytes = encode_request(&RequestPacket { request_id: id, request })?;
        loop {
            match sys::channel_write(endpoint, &bytes, &[]) {
                Ok(()) => break,
                Err(dross_rt::Error::ShouldWait) if !deadline.has_elapsed() => sys::yield_now(),
                Err(_) => { self.endpoint = None; return Err(Error::Unavailable); }
            }
        }
        let mut reply = [0u8; 256];
        let mut handles = [Handle(0); 8];
        let received = sys::channel_read(endpoint, &mut reply, &mut handles, deadline.as_monotonic_ns());
        let close = |handles: &[Handle]| for handle in handles { let _ = sys::close(*handle); };
        let Ok((length, count)) = received else {
            self.endpoint = None;
            return Err(Error::TimedOut);
        };
        match decode_reply(&reply[..length], count) {
            Ok(ReplyPacket { request_id, ordinal, result }) if request_id == id && ordinal == request.ordinal() => match result {
                Ok(reply) => Ok((reply, handles[..count].to_vec())),
                Err(error) => { close(&handles[..count]); Err(error) }
            },
            _ => {
                close(&handles[..count]);
                self.endpoint = None;
                Err(Error::Unavailable)
            }
        }
    }
    pub fn describe(&mut self, deadline: Deadline) -> Result<Vec<Mode>> {
        match self.call(Request::Describe, deadline)?.0 {
            Reply::Describe(modes) => Ok(modes),
            _ => Err(Error::Malformed),
        }
    }
    pub fn status(&mut self, deadline: Deadline) -> Result<Status> {
        match self.call(Request::Status, deadline)?.0 {
            Reply::Status(status) => Ok(status),
            _ => Err(Error::Malformed),
        }
    }
    /// Turns the camera on in mode `index` of `describe`'s list.
    pub fn start(&mut self, index: u32, deadline: Deadline) -> Result<Stream> {
        let (reply, handles) = self.call(Request::Start(index), deadline)?;
        let Reply::Started(mode, _) = reply else { return Err(Error::Malformed) };
        let bytes = (mode.frame_bytes as u64).next_multiple_of(4096);
        let mut stream = Stream { mode, buffers: Vec::new() };
        for (position, &handle) in handles.iter().enumerate() {
            match sys::vm_map(handle, 0, bytes, 0, vm::READ) {
                Ok(at) => stream.buffers.push((handle, at, bytes)),
                Err(_) => {
                    for rest in &handles[position..] { let _ = sys::close(*rest); }
                    drop(stream);
                    let _ = self.stop(deadline);
                    return Err(Error::Unavailable);
                }
            }
        }
        Ok(stream)
    }
    /// The next frame, waiting up to `wait_ms` in the service. Gives back the previous frame's buffer.
    pub fn frame(&mut self, wait_ms: u32, deadline: Deadline) -> Result<FrameInfo> {
        match self.call(Request::Frame(wait_ms), deadline)?.0 {
            Reply::Frame(info) => Ok(info),
            _ => Err(Error::Malformed),
        }
    }
    pub fn controls(&mut self, deadline: Deadline) -> Result<Controls> {
        match self.call(Request::Controls, deadline)?.0 {
            Reply::Controls(controls) => Ok(controls),
            _ => Err(Error::Malformed),
        }
    }
    /// Changes the camera's controls; returns them as the camera now has them.
    pub fn set_controls(&mut self, controls: Controls, deadline: Deadline) -> Result<Controls> {
        match self.call(Request::SetControls(controls), deadline)?.0 {
            Reply::Controls(controls) => Ok(controls),
            _ => Err(Error::Malformed),
        }
    }
    /// Turns the camera off.
    pub fn stop(&mut self, deadline: Deadline) -> Result<()> {
        match self.call(Request::Stop, deadline)?.0 {
            Reply::Stopped => Ok(()),
            _ => Err(Error::Malformed),
        }
    }
}
