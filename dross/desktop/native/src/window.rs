//! Provisional OSCR shared-window client. Native channels/memory are the ABI;
//! this module works in native and Linux-compat programs without Mesa or DRM.
use alloc::{string::String, vec, vec::Vec};
use dross_rt::{Error, Handle, sys};
use oscar_desktop::canvas::Rect;
use oscar_desktop::popup::{PopupClient, PopupNews};
use oscar_desktop::protocol::{Adjustment, 
    Cursor, Input, MAX_CLIPBOARD, MAX_DIMENSION, MAX_PACKET, MAX_PRESENT_DAMAGE, MAX_SURFACES, Message, Packet, Preedit,
    TextState,
};

const OPEN_TIMEOUT_MS: u64 = 30_000;

pub enum Event {
    Input(Input),
    /// The user typed this.
    Text(String),
    /// What the user is composing is now this.
    Preedit(Preedit),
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
    /// The popup asked for is on the screen here, relative to the window, and that's where a popup can go.
    PopupPlaced { placed: Rect, room: Rect },
    /// There's no popup, for now, and the window should do without.
    PopupRefused,
    /// The popup closed by itself, as for a press outside it.
    PopupDismissed,
    /// The server made the window's size (already in `dimensions`) or its minimum this, to fit the screen.
    Adjusted { what: Adjustment, width: u32, height: u32 },
}
/// The surface of a popup, unmapped when it goes.
struct PopupSurface {
    width: u32,
    height: u32,
    memory: Handle,
    at: u64,
    size: u64,
}
impl Drop for PopupSurface {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.size);
        let _ = sys::close(self.memory);
    }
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
    popups: PopupClient,
    popup: Option<PopupSurface>,
    /// Surfaces past the first, from `request_surfaces`: index 1 and on.
    extra: Vec<ExtraSurface>,
    /// Surfaces presented with `present_surface` that the server hasn't released, by index.
    busy: [bool; MAX_SURFACES as usize],
}
/// One of a window's added surfaces, mapped here.
struct ExtraSurface {
    memory: Handle,
    at: u64,
    size: u64,
}
impl Drop for ExtraSurface {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.size);
        let _ = sys::close(self.memory);
    }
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
/// Copies these rectangles of a frame to a surface of the same size, and returns what a present should name: those that
/// have any of the surface in them. With too many to name it names none, which means all of the surface, and so is still
/// true. That goes as well for a list with nothing in it, as all of the surface is what the window already has.
fn copy_damage(surface: *mut u32, width: u32, height: u32, pixels: &[u32], damage: &[Rect]) -> Vec<Rect> {
    let bounds = Rect::new(0, 0, width, height);
    let mut named = Vec::with_capacity(damage.len());
    for rect in damage {
        let rect = rect.intersect(bounds);
        if rect.w == 0 || rect.h == 0 {
            continue;
        }
        for y in rect.y..rect.y + rect.h as i32 {
            let start = y as usize * width as usize + rect.x as usize;
            for (i, &p) in pixels[start..start + rect.w as usize].iter().enumerate() {
                // SAFETY: inside the surface, which the caller has mapped writable and which has `pixels`'s size.
                unsafe {
                    surface.add(start + i).write_volatile(p);
                }
            }
        }
        named.push(rect);
    }
    if named.len() > MAX_PRESENT_DAMAGE {
        named.clear();
    }
    named
}
/// Maps `bytes` of `memory` from `offset`, read-write, at an address that is a multiple of `align` (a power of two).
/// GPU import of host memory needs more than an ordinary mapping's page alignment: Honeykrisp takes whole 16 KiB
/// granules at a 16 KiB address, as the window server sizes surfaces. A free range is found by reserving one with room
/// to align in and giving it back; should another mapping take that range in between, this fails rather than map
/// elsewhere.
pub fn map_aligned(memory: Handle, offset: u64, bytes: u64, align: u64) -> Result<u64, Error> {
    if !align.is_power_of_two() || bytes == 0 || bytes % 4096 != 0 {
        return Err(Error::InvalidArgs);
    }
    let span = bytes.checked_add(align).ok_or(Error::InvalidArgs)?;
    let free = sys::vm_control(dross_abi::task::RESERVE, 0, span, 0)?;
    sys::vm_control(dross_abi::task::UNMAP, free, span, 0)?;
    let wanted = free.next_multiple_of(align);
    let at = sys::vm_map(memory, offset, bytes, wanted, dross_abi::vm::READ | dross_abi::vm::WRITE)?;
    if at != wanted {
        let _ = sys::vm_unmap(at, bytes);
        return Err(Error::InvalidArgs);
    }
    Ok(at)
}

/// Maps a surface from the window server, which sizes it for the window.
fn map_surface(memory: Handle, width: u32, height: u32) -> Result<(u64, u64), Error> {
    // Whole pages, from the pixels' size up to whole 16 KiB granules (what the server gives, for GPU import): a size
    // past that is a mistake.
    let pixels = width as u64 * height as u64 * 4;
    let mapped = sys::mem_size(memory).and_then(|n| {
        if n >= pixels && n <= pixels.next_multiple_of(16384) && n % 4096 == 0 {
            sys::vm_map(memory, 0, n, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).map(|at| (at, n))
        } else {
            Err(Error::InvalidArgs)
        }
    });
    match mapped {
        Ok(mapping) => Ok(mapping),
        Err(e) => {
            let _ = sys::close(memory);
            Err(e)
        }
    }
}
impl Window {
    pub fn open(channel: Handle, width: u32, height: u32, title: &str) -> Result<Self, Error> {
        Self::open_reading(channel, width, height, title, 0)
    }
    /// Like `open`, first telling the server which newer replies this client reads (`UNDERSTANDS_*`): only for a
    /// server that takes it (launcher value `window-adjusted`), as an older one ends the client.
    pub fn open_reading(channel: Handle, width: u32, height: u32, title: &str, understands: u32) -> Result<Self, Error> {
        let result = Self::open_inner(channel, width, height, title, understands);
        if result.is_err() {
            let _ = sys::close(channel);
        }
        result
    }
    fn open_inner(channel: Handle, width: u32, height: u32, title: &str, understands: u32) -> Result<Self, Error> {
        if width < 120 || height < 80 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(Error::InvalidArgs);
        }
        if understands != 0 {
            let packet = Packet::new(1, 0, Message::Understands { features: understands });
            sys::channel_write(channel, &packet.encode().map_err(|_| Error::InvalidArgs)?, &[])?;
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
        // The server may make a child window smaller, to fit the screen.
        let granted = match Packet::decode(&bytes[..n]) {
            Ok(Packet {
                serial: 1,
                window,
                message:
                    Message::CreatedShared {
                        width: w,
                        height: h,
                    },
            }) if window != 0
                && w != 0
                && h != 0
                && w <= MAX_DIMENSION
                && h <= MAX_DIMENSION
                && nh == 1 =>
            {
                Some((window, w, h))
            }
            _ => None,
        };
        let Some((id, width, height)) = granted else {
            for &h in &handles[..nh] {
                let _ = sys::close(h);
            }
            return Err(Error::InvalidArgs);
        };
        let memory = handles[0];
        let (at, size) = map_surface(memory, width, height)?;
        Ok(Self {
            channel,
            id,
            width,
            height,
            memory,
            at,
            size,
            serial: 1,
            in_flight: false,
            configured: None,
            bytes,
            popups: PopupClient::default(),
            popup: None,
            extra: Vec::new(),
            busy: [false; MAX_SURFACES as usize],
        })
    }
    pub fn set_pinch_zoom(&self, enabled: bool) -> Result<(), Error> {
        let features = if enabled { oscar_desktop::protocol::UNDERSTANDS_PINCH_ZOOM } else { 0 };
        let packet = Packet::new(0, 0, Message::Understands { features });
        sys::channel_write(self.channel, &packet.encode().map_err(|_| Error::InvalidArgs)?, &[])
    }

    pub fn send_message(&self, message: Message) -> Result<(), Error> {
        let packet = Packet::new(0, self.id, message)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    pub fn id(&self) -> u32 { self.id }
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
    /// shared buffer keeps what isn't rewritten, and the window server takes only these rectangles
    /// from it. Rectangles outside the window are clipped.
    pub fn present_damage(&mut self, pixels: &[u32], stride: u32, damage: &[Rect]) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::ShouldWait);
        }
        if stride != self.width || pixels.len() != (self.width * self.height) as usize {
            return Err(Error::InvalidArgs);
        }
        let named = copy_damage(self.at as *mut u32, self.width, self.height, pixels, damage);
        self.send_present(named)
    }
    /// Mapping for a native-capable GPU import. Its backing belongs to windowd;
    /// callers must keep this Window alive while using its process mapping.
    pub fn shared_memory(&self) -> (*mut u8, u64) {
        (self.at as *mut u8, self.size)
    }
    /// Present a frame already written by the CPU or a completed GPU operation.
    /// Calling this before the GPU's completion fence is a protocol violation.
    pub fn present_ready(&mut self) -> Result<(), Error> {
        self.send_present(Vec::new())
    }
    /// Says a frame is ready, which differs from the last in `damage`, or everywhere if that's empty.
    fn send_present(&mut self, damage: Vec<Rect>) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::ShouldWait);
        }
        let serial = self.serial.checked_add(1).ok_or(Error::NoResources)?;
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        let message = match self.configured {
            Some(generation) => Message::PresentConfigured { generation },
            None => Message::PresentShared { damage },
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
    /// Replaces the title with this text and a mask of it to show instead of drawing it.
    pub fn set_title_mask(&mut self, title: &str, width: u32, height: u32, mask: &[u8]) -> Result<(), Error> {
        let message = Message::SetTitleMask {
            title: title.into(),
            width,
            height,
            mask: mask.into(),
        };
        let packet = Packet::new(self.serial, self.id, message)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Says what the pointer should look like over this window.
    pub fn set_cursor(&mut self, cursor: Cursor) -> Result<(), Error> {
        let packet = Packet::new(self.serial, self.id, Message::SetCursor(cursor))
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Says what the pointer should look like over the popup, if there is one.
    pub fn set_popup_cursor(&mut self, cursor: Cursor) -> Result<(), Error> {
        let Some(id) = self.popups.open() else {
            return Ok(());
        };
        let packet = Packet::new(self.serial, id, Message::SetCursor(cursor))
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Mirrors the title tab and the close box, for a right-to-left language.
    pub fn set_direction(&mut self, rtl: bool) -> Result<(), Error> {
        let packet = Packet::new(self.serial, self.id, Message::SetDirection { rtl })
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Asks for a popup against this rectangle of the window, in place of any there is. The answer is an
    /// `Event::PopupPlaced` or `Event::PopupRefused`, and its input arrives in this window's coordinates.
    pub fn open_popup(&mut self, anchor: Rect, width: u32, height: u32) -> Result<(), Error> {
        let serial = self.popups.ask();
        self.popup = None;
        let message = Message::CreatePopup {
            anchor_x: anchor.x,
            anchor_y: anchor.y,
            anchor_width: anchor.w,
            anchor_height: anchor.h,
            width,
            height,
        };
        let packet = Packet::new(serial, self.id, message)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Closes the popup, or stops waiting for one.
    pub fn close_popup(&mut self) -> Result<(), Error> {
        self.popup = None;
        match self.popups.close() {
            Some(id) => self.close_window(id),
            None => Ok(()),
        }
    }
    fn close_window(&mut self, id: u32) -> Result<(), Error> {
        let packet = Packet::new(self.serial, id, Message::Close)
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])
    }
    /// Whether the popup's previous frame has been taken, so another may be presented.
    pub fn popup_can_present(&self) -> bool {
        self.popups.can_present()
    }
    /// Like `present_damage`, on the popup.
    pub fn present_popup(&mut self, pixels: &[u32], stride: u32, damage: &[Rect]) -> Result<(), Error> {
        let (Some(surface), Some(id)) = (&self.popup, self.popups.open()) else {
            return Ok(());
        };
        if !self.popups.can_present() {
            return Err(Error::ShouldWait);
        }
        if stride != surface.width || pixels.len() != (surface.width * surface.height) as usize {
            return Err(Error::InvalidArgs);
        }
        let damage = copy_damage(surface.at as *mut u32, surface.width, surface.height, pixels, damage);
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        let packet = Packet::new(self.serial, id, Message::PresentShared { damage })
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])?;
        self.popups.presented();
        Ok(())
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
        self.connect_with(Message::Connect { over })
    }
    /// A new connection to the window server, on which to open a child of this window, modal or not, over this one if `over`.
    pub fn child_connection(&self, modal: bool, over: bool) -> Result<Handle, Error> {
        self.connect_with(Message::ConnectChild { modal, over })
    }
    fn connect_with(&self, message: Message) -> Result<Handle, Error> {
        let packet = Packet::new(self.serial, self.id, message)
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
    /// Says what the focused control wants from the keyboard.
    pub fn set_text_state(&mut self, state: TextState) -> Result<(), Error> {
        let packet = Packet::new(self.serial, self.id, Message::TextState(state))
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
        // A new size ends the added surfaces; the client asks again after presenting the new one.
        self.extra.clear();
        self.busy = [false; MAX_SURFACES as usize];
        Ok(())
    }
    /// Asks the server for `count` more surfaces like the window's, so a frame can be drawn into one while the server
    /// holds another. They arrive as `poll` reads them: `surface_count` says how many there are. Up to `MAX_SURFACES`
    /// in all. Ask only a server that has them: the launcher's value `window-surfaces` says so (2 or more); a server
    /// before them ends a connection that asks.
    pub fn request_surfaces(&mut self, count: u32) -> Result<(), Error> {
        for _ in 0..count.min(MAX_SURFACES - 1) {
            self.send_message(Message::AddSurface)?;
        }
        Ok(())
    }
    /// How many surfaces the window has: 1, and those `request_surfaces` brought.
    pub fn surface_count(&self) -> u32 {
        1 + self.extra.len() as u32
    }
    /// Surface `index`'s mapping here: 0 is `shared_memory`.
    pub fn surface(&self, index: u32) -> Option<(*mut u8, u64)> {
        match index {
            0 => Some(self.shared_memory()),
            n => self.extra.get(n as usize - 1).map(|s| (s.at as *mut u8, s.size)),
        }
    }
    /// Whether surface `index` exists and the server isn't holding it.
    pub fn is_free(&self, index: u32) -> bool {
        index < self.surface_count() && !self.busy[index as usize]
    }
    /// A surface the server isn't holding, to draw the next frame into.
    pub fn free_surface(&self) -> Option<u32> {
        (0..self.surface_count()).find(|&i| !self.busy[i as usize])
    }
    /// Presents the finished frame in surface `index` (a completed GPU operation's, or the CPU's), which differs from
    /// the last only in `damage`, or everywhere if that's empty. The surface is the server's until it releases it;
    /// another may be drawn into and presented meanwhile. Not for a frame on a `Configure`'s new surface.
    pub fn present_surface(&mut self, index: u32, damage: &[Rect]) -> Result<(), Error> {
        if index >= self.surface_count() || self.busy[index as usize] || self.configured.is_some()
            || damage.len() > MAX_PRESENT_DAMAGE
        {
            return Err(Error::InvalidArgs);
        }
        let serial = self.serial.checked_add(1).ok_or(Error::NoResources)?;
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        let packet = Packet::new(serial, self.id, Message::PresentSurface { index, damage: damage.to_vec() })
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
        sys::channel_write(self.channel, &packet, &[])?;
        self.serial = serial;
        self.in_flight = true;
        self.busy[index as usize] = true;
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
            Ok(p) => p,
            _ => {
                close_handles(&handles[..nh]);
                return Err(Error::InvalidArgs);
            }
        };
        let news = self.popups.read(self.id, &p);
        let surfaced = matches!(news, PopupNews::Placed { .. } | PopupNews::Unwanted(_));
        if news != PopupNews::Other && nh != usize::from(surfaced) {
            close_handles(&handles[..nh]);
            return Err(Error::InvalidArgs);
        }
        match news {
            PopupNews::Other => {}
            PopupNews::Stale | PopupNews::FrameDone => return Ok(None),
            PopupNews::Invalid => return Err(Error::InvalidArgs),
            PopupNews::Input(input) => return Ok(Some(Event::Input(input))),
            PopupNews::Refused => return Ok(Some(Event::PopupRefused)),
            PopupNews::Dismissed => {
                self.popup = None;
                return Ok(Some(Event::PopupDismissed));
            }
            PopupNews::Unwanted(id) => {
                close_handles(&handles[..nh]);
                self.close_window(id)?;
                return Ok(None);
            }
            PopupNews::Placed { placed, room } => {
                return Ok(Some(match map_surface(handles[0], placed.w, placed.h) {
                    Ok((at, size)) => {
                        self.popup = Some(PopupSurface {
                            width: placed.w,
                            height: placed.h,
                            memory: handles[0],
                            at,
                            size,
                        });
                        Event::PopupPlaced { placed, room }
                    }
                    Err(_) => {
                        self.close_popup()?;
                        Event::PopupRefused
                    }
                }));
            }
        }
        if p.window != self.id {
            close_handles(&handles[..nh]);
            return Err(Error::InvalidArgs);
        }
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
        if let Message::SurfaceAdded { index } = p.message {
            if nh != 1 || index != self.surface_count() || index >= MAX_SURFACES {
                close_handles(&handles[..nh]);
                return Err(Error::InvalidArgs);
            }
            let (at, size) = map_surface(handles[0], self.width, self.height)?;
            self.extra.push(ExtraSurface { memory: handles[0], at, size });
            return Ok(None);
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
            // A multi-surface client's earlier frame: pacing only.
            Message::FrameDone => None,
            Message::SurfaceReleased { index } if index < MAX_SURFACES => {
                self.busy[index as usize] = false;
                None
            }
            Message::TextEdit(edit) => Some(Event::TextEdit(edit)),
            Message::InputContext { session, state } => {
                Some(Event::InputContext { session, state })
            }
            Message::TextReply(reply) => Some(Event::TextReply(reply)),
            Message::Input(input) => Some(Event::Input(input)),
            Message::Text(text) => Some(Event::Text(text)),
            Message::Preedit(preedit) => Some(Event::Preedit(preedit)),
            Message::Focus(f) => Some(Event::Focus(f)),
            Message::CloseRequested | Message::Closed => Some(Event::Close),
            Message::Adjusted { what, width, height } => Some(Event::Adjusted { what, width, height }),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn presented(damage: &[Rect]) -> (Vec<u32>, Vec<Rect>) {
        let pixels: Vec<u32> = (1..=120 * 80).collect();
        let mut surface = vec![0; pixels.len()];
        let named = copy_damage(surface.as_mut_ptr(), 120, 80, &pixels, damage);
        (surface, named)
    }

    #[test]
    fn only_what_is_damaged_arrives_and_only_what_arrives_is_named() {
        let (surface, named) = presented(&[Rect::new(2, 1, 3, 2), Rect::new(118, 79, 50, 50)]);
        assert_eq!(named, [Rect::new(2, 1, 3, 2), Rect::new(118, 79, 2, 1)]);
        let written = surface.iter().filter(|p| **p != 0).count();
        assert_eq!(written, 3 * 2 + 2);
        assert_eq!(surface[120 + 2], 120 + 3);
        assert_eq!(surface[120 * 80 - 1], 120 * 80);
    }

    #[test]
    fn rectangles_with_nothing_of_the_window_in_them_are_left_out() {
        let (surface, named) = presented(&[
            Rect::new(i32::MAX, 0, 5, 80),
            Rect::new(0, i32::MAX, 5, u32::MAX),
            Rect::new(i32::MIN, i32::MIN, 5, 5),
            Rect::new(120, 79, 1, 1),
            Rect::new(0, 0, 0, 80),
        ]);
        assert_eq!(named, []);
        assert!(surface.iter().all(|p| *p == 0));
    }

    #[test]
    fn more_than_a_present_can_name_names_none_which_is_all_of_it() {
        let many: Vec<Rect> = (0..=MAX_PRESENT_DAMAGE as i32).map(|i| Rect::new(i, i, 1, 1)).collect();
        let (surface, named) = presented(&many);
        assert_eq!(named, []);
        assert_eq!(surface.iter().filter(|p| **p != 0).count(), many.len());
        let (_, named) = presented(&many[1..]);
        assert_eq!(named, &many[1..]);
        Packet::new(1, 1, Message::PresentShared { damage: named }).encode().unwrap();
    }
}
