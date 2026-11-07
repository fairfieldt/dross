//! Provisional OSCR shared-window client. Native channels/memory are the ABI;
//! this module works in native and Linux-compat programs without Mesa or DRM.
use alloc::{string::String, vec, vec::Vec};
use dross_rt::{Error, Handle, sys};
use oscar_desktop::canvas::Rect;
use oscar_desktop::protocol::{Input, MAX_CLIPBOARD, MAX_DIMENSION, MAX_PACKET, Message, Packet};

const OPEN_TIMEOUT_MS: u64 = 30_000;

pub enum Event {
    Input(Input),
    TextEdit(oscar_desktop::input::TextEdit),
    InputContext {
        session: u64,
        state: Option<oscar_desktop::input::TextState>,
    },
    TextReply(oscar_desktop::input::TextReply),
    Focus(bool),
    Close,
    /// The user chose this size. The next frame must cover all of it.
    Resized { width: u32, height: u32 },
    /// The answer to `request_clipboard`. Empty if there's nothing to paste.
    Clipboard(String),
}
pub struct Window {
    channel: Handle,
    id: u32,
    width: u32,
    height: u32,
    memory: Handle,
    at: u64,
    size: u64,
    serial: u32,
    in_flight: bool,
    /// A size taken from a `Configure`, whose generation the next present names.
    configured: Option<u32>,
    bytes: Vec<u8>,
}
/// The text in memory from the window server, which is closed after.
fn take_text(memory: Handle, len: u32) -> Option<String> {
    let size = (len as u64).next_multiple_of(4096);
    let text = (|| {
        if len as usize > MAX_CLIPBOARD || sys::mem_size(memory).ok()? < len as u64 {
            return None;
        }
        let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len as usize).ok()?;
        // SAFETY: inside the mapping just made.
        bytes.extend_from_slice(unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) });
        let _ = sys::vm_unmap(at, size);
        String::from_utf8(bytes).ok()
    })();
    let _ = sys::close(memory);
    text
}
/// Maps a surface from the window server, which sizes it for the window.
fn map_surface(memory: Handle, width: u32, height: u32) -> Result<(u64, u64), Error> {
    let size = (width as u64 * height as u64 * 4).next_multiple_of(4096);
    let mapped = sys::mem_size(memory).and_then(|n| {
        if n == size {
            sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
        } else {
            Err(Error::InvalidArgs)
        }
    });
    match mapped {
        Ok(at) => Ok((at, size)),
        Err(e) => {
            let _ = sys::close(memory);
            Err(e)
        }
    }
}
impl Window {
    pub fn open(channel: Handle, width: u32, height: u32, title: &str) -> Result<Self, Error> {
        let result = Self::open_inner(channel, width, height, title);
        if result.is_err() {
            let _ = sys::close(channel);
        }
        result
    }
    fn open_inner(channel: Handle, width: u32, height: u32, title: &str) -> Result<Self, Error> {
        if width < 120 || height < 80 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(Error::InvalidArgs);
        }
        let packet = Packet::new(
            1,
            0,
            Message::CreateShared {
                width,
                height,
                title: title.into(),
            },
        );
        sys::channel_write(
            channel,
            &packet.encode().map_err(|_| Error::InvalidArgs)?,
            &[],
        )?;
        let mut bytes = vec![0; MAX_PACKET];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        // A GPU window server loads its graphics stack before it answers.
        let (n, nh) = sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(OPEN_TIMEOUT_MS))?;
        let decoded = Packet::decode(&bytes[..n]);
        let valid = matches!(&decoded,Ok(Packet {serial:1,window,message:Message::CreatedShared{width:w,height:h}}) if *window!=0 && *w>=120 && *h>=80 && *w<=MAX_DIMENSION && *h<=MAX_DIMENSION);
        if !valid || nh != 1 {
            for &h in &handles[..nh] {
                let _ = sys::close(h);
            }
            return Err(Error::InvalidArgs);
        }
        let Message::CreatedShared { width, height } = decoded.as_ref().unwrap().message else {
            unreachable!()
        };
        let memory = handles[0];
        let (at, size) = map_surface(memory, width, height)?;
        Ok(Self {
            channel,
            id: decoded.unwrap().window,
            width,
            height,
            memory,
            at,
            size,
            serial: 1,
            in_flight: false,
            configured: None,
            bytes,
        })
    }
    pub fn send_message(&self, message: Message) -> Result<(), Error> {
        let packet = Packet::new(0, self.id, message)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    pub fn can_present(&self) -> bool {
        !self.in_flight
    }
    /// Copies one complete frame into the shared buffer. Reuse is forbidden until
    /// FrameDone acknowledges a server-owned snapshot, independently of GPU/scanout.
    pub fn present(&mut self, pixels: &[u32]) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::ShouldWait);
        }
        if pixels.len() != (self.width * self.height) as usize {
            return Err(Error::InvalidArgs);
        }
        for (i, &p) in pixels.iter().enumerate() {
            // SAFETY: fixed-size server-owned memory mapped writable above.
            unsafe {
                (self.at as *mut u32).add(i).write_volatile(p);
            }
        }
        self.present_ready()
    }
    /// Like `present` for a frame that differs from the last only in `damage`, in pixels. The
    /// shared buffer keeps what isn't rewritten. Rectangles outside the window are clipped.
    pub fn present_damage(&mut self, pixels: &[u32], stride: u32, damage: &[Rect]) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::ShouldWait);
        }
        if stride != self.width || pixels.len() != (self.width * self.height) as usize {
            return Err(Error::InvalidArgs);
        }
        let bounds = Rect::new(0, 0, self.width, self.height);
        for rect in damage {
            let rect = rect.intersect(bounds);
            for y in rect.y..rect.y + rect.h as i32 {
                let start = y as usize * self.width as usize + rect.x as usize;
                for (i, &p) in pixels[start..start + rect.w as usize].iter().enumerate() {
                    // SAFETY: inside the fixed-size server-owned memory mapped writable above.
                    unsafe {
                        (self.at as *mut u32).add(start + i).write_volatile(p);
                    }
                }
            }
        }
        self.present_ready()
    }
    /// Mapping for a native-capable GPU import. Its backing belongs to windowd;
    /// callers must keep this Window alive while using its process mapping.
    pub fn shared_memory(&self) -> (*mut u8, u64) {
        (self.at as *mut u8, self.size)
    }
    /// Present a frame already written by the CPU or a completed GPU operation.
    /// Calling this before the GPU's completion fence is a protocol violation.
    pub fn present_ready(&mut self) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::ShouldWait);
        }
        let serial = self.serial.checked_add(1).ok_or(Error::NoResources)?;
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        let message = match self.configured {
            Some(generation) => Message::PresentConfigured { generation },
            None => Message::PresentShared,
        };
        let packet = Packet::new(serial, self.id, message)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])?;
        self.serial = serial;
        self.in_flight = true;
        self.configured = None;
        Ok(())
    }
    pub fn set_title(&mut self, title: &str) -> Result<(), Error> {
        let packet = Packet::new(self.serial, self.id, Message::SetTitle(title.into()))
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Tells the window server what the user copied. Too long is refused here.
    pub fn set_clipboard(&mut self, text: &str) -> Result<(), Error> {
        if text.len() > MAX_CLIPBOARD {
            return Err(Error::InvalidArgs);
        }
        let size = (text.len() as u64).next_multiple_of(4096).max(4096);
        let memory = sys::mem_create(size, 0)?;
        let sent = (|| {
            let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)?;
            // SAFETY: the mapping just made holds at least this many bytes.
            unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), at as *mut u8, text.len()) };
            let _ = sys::vm_unmap(at, size);
            let message = Message::ClipboardOffer { len: text.len() as u32 };
            let packet = Packet::new(self.serial, self.id, message)
                .encode()
                .map_err(|_| Error::InvalidArgs)?;
            sys::channel_write(self.channel, &packet, &[memory])
        })();
        if sent.is_err() {
            let _ = sys::close(memory);
        }
        sent
    }
    /// Asks for what's copied. The answer is an `Event::Clipboard`.
    pub fn request_clipboard(&mut self) -> Result<(), Error> {
        let packet = Packet::new(self.serial, self.id, Message::ClipboardRequest)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// A new connection to the window server, on which to open another window of this program, over this one if `over`.
    pub fn connection(&self, over: bool) -> Result<Handle, Error> {
        let packet = Packet::new(self.serial, self.id, Message::Connect { over })
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        let (ours, theirs) = sys::channel_create()?;
        if let Err(error) = sys::channel_write(self.channel, &packet, &[theirs]) {
            let _ = sys::close(ours);
            let _ = sys::close(theirs);
            return Err(error);
        }
        Ok(ours)
    }
    /// Lets the user resize the window, down to this size.
    pub fn set_resizable(&mut self, min_width: u32, min_height: u32) -> Result<(), Error> {
        let packet = Packet::new(
            self.serial,
            self.id,
            Message::SetResizable {
                min_width,
                min_height,
            },
        )
        .encode()
        .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Moves to the surface of a `Configure`. A frame in flight on the old one still finishes.
    fn take_surface(&mut self, memory: Handle, width: u32, height: u32) -> Result<(), Error> {
        let (at, size) = map_surface(memory, width, height)?;
        let _ = sys::vm_unmap(self.at, self.size);
        let _ = sys::close(self.memory);
        (self.memory, self.at, self.size) = (memory, at, size);
        (self.width, self.height) = (width, height);
        Ok(())
    }
    pub fn poll(&mut self, deadline: u64) -> Result<Option<Event>, Error> {
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, nh) = sys::channel_read(self.channel, &mut self.bytes, &mut handles, deadline)?;
        let close_handles = |handles: &[Handle]| {
            for &h in handles {
                let _ = sys::close(h);
            }
        };
        let p = match Packet::decode(&self.bytes[..n]) {
            Ok(p) if p.window == self.id => p,
            _ => {
                close_handles(&handles[..nh]);
                return Err(Error::InvalidArgs);
            }
        };
        if let Message::Configure {
            generation,
            width,
            height,
        } = p.message
        {
            if nh != 1 || width > MAX_DIMENSION || height > MAX_DIMENSION {
                close_handles(&handles[..nh]);
                return Err(Error::InvalidArgs);
            }
            self.take_surface(handles[0], width, height)?;
            self.configured = Some(generation);
            return Ok(Some(Event::Resized { width, height }));
        }
        if let Message::ClipboardData { len } = p.message {
            return match (len, nh) {
                (0, 0) => Ok(Some(Event::Clipboard(String::new()))),
                (_, 1) => Ok(Some(Event::Clipboard(take_text(handles[0], len).unwrap_or_default()))),
                _ => {
                    close_handles(&handles[..nh]);
                    Err(Error::InvalidArgs)
                }
            };
        }
        if nh != 0 {
            close_handles(&handles[..nh]);
            return Err(Error::InvalidArgs);
        }
        Ok(match p.message {
            Message::FrameDone if self.in_flight && p.serial == self.serial => {
                self.in_flight = false;
                None
            }
            Message::TextEdit(edit) => Some(Event::TextEdit(edit)),
            Message::InputContext { session, state } => {
                Some(Event::InputContext { session, state })
            }
            Message::TextReply(reply) => Some(Event::TextReply(reply)),
            Message::Input(input) => Some(Event::Input(input)),
            Message::Focus(f) => Some(Event::Focus(f)),
            Message::CloseRequested | Message::Closed => Some(Event::Close),
            _ => return Err(Error::InvalidArgs),
        })
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        if let Ok(bytes) = Packet::new(self.serial, self.id, Message::Close).encode() {
            let _ = sys::channel_write(self.channel, &bytes, &[]);
        }
        let _ = sys::vm_unmap(self.at, self.size);
        let _ = sys::close(self.memory);
        let _ = sys::close(self.channel);
    }
}
