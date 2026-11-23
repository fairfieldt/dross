//! A snapshot belongs to the shell. Taking a picture and saving it never waits on file I/O in windowd.
use super::{Canvas, Handle, Server, memory_with, sys};
use dross_rt::owned::OwnedHandle;

pub(super) struct Snapshot {
    size: (u32, u32),
    memory: OwnedHandle,
}
impl Snapshot {
    pub(super) fn take(server: &Server) -> Option<Self> {
        let size = server.dimensions();
        let mut scene = Canvas::new(size.0, size.1).ok()?;
        server.paint_reference(&mut scene);
        let pixels = scene.pixels();
        // SAFETY: every pixel is an initialized u32 and this reads only its four bytes.
        let raw = unsafe { core::slice::from_raw_parts(pixels.as_ptr().cast(), core::mem::size_of_val(pixels)) };
        // SAFETY: memory_with returns sole ownership of a new handle.
        let memory = unsafe { OwnedHandle::from_raw(memory_with(raw)?) };
        Some(Self { size, memory })
    }
    pub(super) fn send(self, channel: Handle) {
        let mut reply = *b"SHOT00000000";
        reply[4..8].copy_from_slice(&self.size.0.to_le_bytes());
        reply[8..].copy_from_slice(&self.size.1.to_le_bytes());
        if sys::channel_write(channel, &reply, &[self.memory.as_handle().as_raw()]).is_ok() {
            self.memory.into_raw();
        }
    }
}

#[derive(Default)]
pub(super) struct Capture {
    key: Option<(Snapshot, u64)>,
    menu: Option<(OwnedHandle, u32, u64)>,
}
impl Capture {
    /// Preserve the actual frame at the key press even when the launcher is busy.
    pub(super) fn key(&mut self, server: &Server, launcher: Handle) {
        if !server.phone_locked() && let Some(snapshot) = Snapshot::take(server) {
            self.key = Some((snapshot, sys::after_ms(5000)));
            let _ = sys::channel_write(launcher, b"SSKY", &[]);
        }
    }
    pub(super) fn request(&mut self, server: &Server, endpoint: OwnedHandle, hidden: u32) {
        if server.phone_locked() { return; }
        if hidden == 0 {
            if let Some((snapshot, deadline)) = self.key.take() && sys::clock() < deadline {
                snapshot.send(endpoint.as_handle().as_raw());
            }
        } else {
            self.menu = Some((endpoint, hidden, sys::after_ms(2000)));
        }
    }
    pub(super) fn poll(&mut self, server: &Server) {
        let now = sys::clock();
        if server.phone_locked() {
            self.key = None;
            self.menu = None;
            return;
        }
        if self.key.as_ref().is_some_and(|(_, end)| now >= *end) { self.key = None; }
        if let Some((_, window, end)) = &self.menu
            && (server.window_rect(*window).is_none() || now >= *end)
            && let Some((reply, _, deadline)) = self.menu.take()
            && now < deadline && let Some(frame) = Snapshot::take(server)
        {
            frame.send(reply.as_handle().as_raw());
        }
    }
}
