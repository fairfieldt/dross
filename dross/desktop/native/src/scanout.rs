//! Provisional exclusive current-mode display channel. The capability is provided
//! by the supervisor; application/window channels cannot reach it.
use dross_rt::{Error, Handle, sys};
use oscar_desktop::pixels::Format;

fn finish_release(
    released: &mut bool,
    pending: &mut bool,
    mut send: impl FnMut() -> Result<(), Error>,
    mut receive: impl FnMut() -> Result<i64, Error>,
) -> Result<(), Error> {
    if *released {
        return Ok(());
    }
    if !*pending {
        send()?;
        *pending = true;
    }
    // Transport timeout is not cancellation. Consume the outstanding response
    // on retry before issuing any further operation on the reusable endpoint.
    let status = receive()?;
    *pending = false;
    if status != 0 {
        return Err(Error::NoResources);
    }
    *released = true;
    Ok(())
}
pub struct Scanout {
    channel: Handle,
    memory: Handle,
    at: u64,
    bytes: u64,
    width: u32,
    height: u32,
    pitch: u32,
    /// The pixels' size and layout: 32-bit XRGB, or RGB565 (radeond on an 18-bit panel).
    format: Format,
    pub frame: u32,
    pub presents: u64,
    pub index: u32,
    released: bool,
    release_pending: bool,
    /// Requests whose replies timed out: the display service still owes them, in order.
    owed: u32,
}
/// What a reply to ACQUIRE holds: the lease's description and its memory.
const ACQUIRED: usize = 48;
/// A message no request asked for, of this length: the display service started again, and every lease an earlier
/// run gave is over (gpud's display.rs, oscar-scanout's LEASE_ENDED). No reply has this length.
const NOTICE: usize = 16;
/// The next reply on `channel`, past any notice.
fn reply(channel: Handle, bytes: &mut [u8; ACQUIRED], handles: &mut [Handle; 64], deadline: u64) -> Result<(usize, usize), Error> {
    loop {
        let (n, nh) = sys::channel_read(channel, bytes, handles, deadline)?;
        if n != NOTICE || nh != 0 {
            return Ok((n, nh));
        }
    }
}
/// gpud's answer to ACQUIRE while its service stops (Linux errno).
const ESHUTDOWN: i64 = 108;
/// A successful ACQUIRE reply's CRTC, width, height, pitch, frame, memory size and pixel format (the flags word's bits
/// 8-15, oscar-scanout's `Format`: 0 XRGB8888, 1 RGB565; any other is refused).
fn parse(reply: &[u8; ACQUIRED], n: usize) -> Result<(u32, u32, u32, u32, u32, u64, Format), Error> {
    let word = |at| u32::from_le_bytes(reply[at..at + 4].try_into().unwrap());
    let (index, width, height, pitch, frame) = (word(8), word(12), word(16), word(20), word(32));
    let bytes = u64::from_le_bytes(reply[40..48].try_into().unwrap());
    let format = match (word(36) >> 8) & 0xff {
        0 => Format::Xrgb8888,
        1 => Format::Rgb565,
        _ => return Err(Error::InvalidArgs),
    };
    if n != ACQUIRED
        || width == 0
        || height == 0
        || pitch < width
        || width > 4096
        || height > 4096
        || bytes < pitch as u64 * height as u64 * format.bytes() as u64
        || bytes > 64 << 20
    {
        return Err(Error::InvalidArgs);
    }
    Ok((index, width, height, pitch, frame, bytes, format))
}
impl Scanout {
    pub fn acquire(channel: Handle) -> Result<Self, Error> {
        Self::acquire_within(channel, 2000)
    }
    /// As `acquire`, waiting up to `ms` for the driver's answer: one that brings its display up from reset first (five's
    /// gpud runs Cedar's ASIC init) answers its first request only once that is done.
    pub fn acquire_within(channel: Handle, ms: u64) -> Result<Self, Error> {
        let result = Self::acquire_inner(channel, ms);
        if result.is_err() {
            let _ = sys::close(channel);
        }
        result
    }
    fn acquire_inner(channel: Handle, ms: u64) -> Result<Self, Error> {
        let mut request = [0u8; 8];
        request[4..].copy_from_slice(&u32::MAX.to_le_bytes());
        sys::channel_write(channel, &request, &[])?;
        let mut bytes = [0u8; ACQUIRED];
        let mut handles = [Handle(0); 64];
        let (n, nh) = reply(channel, &mut bytes, &mut handles, sys::after_ms(ms))?;
        let reply = bytes;
        let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
        if status != 0 || n != 48 || nh != 1 {
            for &h in &handles[..nh] {
                let _ = sys::close(h);
            }
            return Err(Error::NoResources);
        }
        let (index, width, height, pitch, frame, bytes, format) = match parse(&reply, n) {
            Ok(lease) => lease,
            Err(error) => {
                let _ = sys::close(handles[0]);
                return Err(error);
            }
        };
        let memory = handles[0];
        let at = match sys::vm_map(memory, 0, bytes, 0, 3) {
            Ok(at) => at,
            Err(error) => {
                let _ = sys::close(memory);
                return Err(error);
            }
        };
        Ok(Self {
            channel,
            memory,
            at,
            bytes,
            width,
            height,
            pitch,
            format,
            frame,
            index,
            released: false,
            release_pending: false,
            presents: 0,
            owed: 0,
        })
    }
    /// A new lease on the same channel, after the display service restarted (its gpud service stopped and started
    /// again, which ends every lease): the replies still owed first, then ACQUIRE again, ending first a lease the
    /// service still holds. The dimensions must not change. Waits up to `ms` for the service.
    pub fn reacquire(&mut self, ms: u64) -> Result<(), Error> {
        let deadline = sys::after_ms(ms);
        let mut reply = [0u8; ACQUIRED];
        // One reply; a lease it carries (ACQUIRE's) is returned, other handles closed.
        fn read(channel: Handle, reply: &mut [u8; ACQUIRED], deadline: u64) -> Result<(usize, Option<Handle>), Error> {
            let mut handles = [Handle(0); 64];
            let (n, nh) = self::reply(channel, reply, &mut handles, deadline)?;
            let lease = (n == ACQUIRED && nh == 1).then_some(handles[0]);
            for &h in &handles[..nh] {
                if Some(h) != lease { let _ = sys::close(h); }
            }
            Ok((n, lease))
        }
        let mut released = false;
        loop {
            while self.owed > 0 {
                // A run that was killed may have read a request and never answered it: such a reply never comes.
                let (_, lease) = match read(self.channel, &mut reply, deadline.min(sys::after_ms(3000))) {
                    Ok(got) => got,
                    Err(Error::TimedOut) => {
                        self.owed = 0;
                        break;
                    }
                    Err(error) => return Err(error),
                };
                self.owed -= 1;
                // A late answer to an ACQUIRE: the service ends that lease at the RELEASE below.
                if let Some(h) = lease { let _ = sys::close(h); }
            }
            if sys::clock() >= deadline {
                return Err(Error::TimedOut);
            }
            let mut request = [0u8; 8];
            request[4..].copy_from_slice(&u32::MAX.to_le_bytes());
            sys::channel_write(self.channel, &request, &[])?;
            // An ACQUIRE that a stopping run read and couldn't answer is never answered: ask again.
            let (n, lease) = match read(self.channel, &mut reply, deadline.min(sys::after_ms(3000))) {
                Ok(got) => got,
                Err(Error::TimedOut) => {
                    self.owed += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
            if let Some(memory) = lease.filter(|_| status == 0) {
                let (index, width, height, pitch, frame, bytes, format) = parse(&reply, n).inspect_err(|_| { let _ = sys::close(memory); })?;
                if (width, height) != self.dimensions() || format != self.format {
                    let _ = sys::close(memory);
                    return Err(Error::InvalidArgs);
                }
                let at = sys::vm_map(memory, 0, bytes, 0, 3).inspect_err(|_| { let _ = sys::close(memory); })?;
                let _ = sys::vm_unmap(self.at, self.bytes);
                let _ = sys::close(self.memory);
                (self.memory, self.at, self.bytes, self.pitch, self.frame, self.index) = (memory, at, bytes, pitch, frame, index);
                (self.released, self.release_pending) = (false, false);
                return Ok(());
            }
            if let Some(h) = lease { let _ = sys::close(h); }
            if status == -ESHUTDOWN {
                // The old run is still stopping.
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(100));
            } else if !released {
                // The service still holds a lease, the one this owner had: end it, then take a new one.
                released = true;
                let mut request = [0u8; 8];
                request[..4].copy_from_slice(&2u32.to_le_bytes());
                sys::channel_write(self.channel, &request, &[])?;
                read(self.channel, &mut reply, deadline).inspect_err(|_| self.owed += 1)?;
            } else {
                return Err(Error::NoResources);
            }
            if sys::clock() >= deadline {
                return Err(Error::TimedOut);
            }
        }
    }
    /// Whether the display service has started again since this lease, which that ends: a notice waiting while
    /// no reply is owed. Doesn't wait.
    pub fn lease_ended(&mut self) -> bool {
        if self.owed > 0 || self.released || self.release_pending {
            return false;
        }
        let mut bytes = [0u8; ACQUIRED];
        let mut handles = [Handle(0); 64];
        match sys::channel_read(self.channel, &mut bytes, &mut handles, 0) {
            Ok((n, nh)) => {
                for &h in &handles[..nh] { let _ = sys::close(h); }
                n == NOTICE && nh == 0
            }
            Err(_) => false,
        }
    }
    /// A live lease with at least one acknowledged frame and no unresolved requests.
    pub(crate) fn ready_for_sleep(&self) -> bool {
        !self.released && !self.release_pending && self.owed == 0 && self.presents > 0
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    pub fn format(&self) -> Format {
        self.format
    }
    /// Export only this owner's process mapping to a native-memory GPU import.
    /// The server retains the allocation until copy and scanout completion.
    pub fn shared_memory(&self) -> (*mut u8, u64, u32) {
        (self.at as *mut u8, self.bytes, self.pitch)
    }
    /// Publish staging only after the compositor's GPU completion fence.
    pub fn present_ready(&mut self) -> Result<u32, Error> {
        if self.released || self.release_pending {
            return Err(Error::Busy);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        let mut request = [0u8; 8];
        request[..4].copy_from_slice(&1u32.to_le_bytes());
        sys::channel_write(self.channel, &request, &[])?;
        let mut reply = [0u8; ACQUIRED];
        let mut handles = [Handle(0); 64];
        let (n, nh) = self::reply(self.channel, &mut reply, &mut handles, sys::after_ms(1000))
            .inspect_err(|_| self.owed += 1)?;
        for &h in &handles[..nh] {
            let _ = sys::close(h);
        }
        if n != 12 || nh != 0 || i64::from_le_bytes(reply[..8].try_into().unwrap()) != 0 {
            return Err(Error::NoResources);
        }
        let frame = u32::from_le_bytes(reply[8..12].try_into().unwrap());
        if frame == self.frame {
            return Err(Error::InvalidArgs);
        }
        self.frame = frame;
        self.presents += 1;
        Ok(self.frame)
    }
    /// Restore the retained firmware plane and wait for driver acknowledgement.
    pub fn release(&mut self) -> Result<(), Error> {
        let channel = self.channel;
        finish_release(
            &mut self.released,
            &mut self.release_pending,
            || {
                let mut request = [0u8; 8];
                request[..4].copy_from_slice(&2u32.to_le_bytes());
                sys::channel_write(channel, &request, &[])
            },
            || {
                let mut bytes = [0u8; ACQUIRED];
                let mut handles = [Handle(0); 64];
                let (n, nh) = reply(channel, &mut bytes, &mut handles, sys::after_ms(1000))?;
                let reply: [u8; 8] = bytes[..8].try_into().unwrap();
                for &h in &handles[..nh] {
                    let _ = sys::close(h);
                }
                if n != 8 || nh != 0 {
                    return Err(Error::InvalidArgs);
                }
                Ok(i64::from_le_bytes(reply))
            },
        )
    }
}

impl Drop for Scanout {
    fn drop(&mut self) {
        // A timed-out request is still in flight. Keep its endpoint and staging
        // mapping live; a release retry consumes that request's acknowledgement
        // instead of sending another request and poisoning the next lease.
        if self.release().is_err() {
            return;
        }
        let _ = sys::close(self.channel);
        let _ = sys::vm_unmap(self.at, self.bytes);
        let _ = sys::close(self.memory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn the_reply_says_the_pixels_format() {
        let reply = |format: u32, bytes: u64| {
            let mut reply = [0u8; ACQUIRED];
            for (at, word) in [(12, 1280), (16, 600), (20, 1280), (32, 1), (36, 3 | format << 8)] {
                reply[at..at + 4].copy_from_slice(&u32::to_le_bytes(word));
            }
            reply[40..].copy_from_slice(&bytes.to_le_bytes());
            reply
        };
        let narrow = 1280 * 600 * 2;
        assert_eq!(parse(&reply(0, narrow * 2), ACQUIRED).map(|r| r.6), Ok(Format::Xrgb8888));
        assert_eq!(parse(&reply(1, narrow), ACQUIRED).map(|r| r.6), Ok(Format::Rgb565));
        // Too little memory for 32-bit pixels, a format this server doesn't know.
        assert_eq!(parse(&reply(0, narrow), ACQUIRED), Err(Error::InvalidArgs));
        assert_eq!(parse(&reply(2, narrow * 2), ACQUIRED), Err(Error::InvalidArgs));
    }
    #[test]
    fn release_timeout_retry_waits_for_original_acknowledgement() {
        let mut released = false;
        let mut pending = false;
        let sends = Cell::new(0);
        let mut send = || {
            sends.set(sends.get() + 1);
            Ok(())
        };
        assert_eq!(
            finish_release(&mut released, &mut pending, &mut send, || Err(
                Error::TimedOut
            )),
            Err(Error::TimedOut)
        );
        assert!(!released && pending);
        assert_eq!(sends.get(), 1);
        assert_eq!(
            finish_release(&mut released, &mut pending, &mut send, || Ok(0)),
            Ok(())
        );
        assert!(released && !pending);
        assert_eq!(
            sends.get(),
            1,
            "retry must not queue a second reply before reacquire"
        );
        assert_eq!(
            finish_release(&mut released, &mut pending, &mut send, || panic!(
                "already released"
            )),
            Ok(())
        );
        assert_eq!(sends.get(), 1);
    }
    #[test]
    fn failed_restore_acknowledgement_allows_an_explicit_release_retry() {
        let mut released = false;
        let mut pending = false;
        let sends = Cell::new(0);
        let mut send = || {
            sends.set(sends.get() + 1);
            Ok(())
        };
        assert_eq!(
            finish_release(&mut released, &mut pending, &mut send, || Ok(-110)),
            Err(Error::NoResources)
        );
        assert!(!released && !pending);
        assert_eq!(
            finish_release(&mut released, &mut pending, &mut send, || Ok(0)),
            Ok(())
        );
        assert!(released);
        assert_eq!(sends.get(), 2);
    }
}
