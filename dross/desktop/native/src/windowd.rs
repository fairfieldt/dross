use crate::{idle, read};
use alloc::{boxed::Box, collections::VecDeque, sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sync::Mutex, sys};
use oscar_desktop::{
    canvas::{Canvas, Rect},
    pixels::{self, Device, Engine, Format},
    protocol::{Fault, Input, Key, KeyState, MAX_CLIPBOARD, MAX_PACKET, MAX_SURFACES, Message, Packet},
    seat::{KeyRepeat, NotInput, Reset, SeatPointer, SeatWriters},
    server::{Frame, Client, Delivery, MAX_WINDOWS, Server, home_apps},
    settings::{self, Refused, Setting},
    status::{Cutout, StatusSource},
};

struct Pending {
    packet: Packet,
    memory: Option<Handle>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(h) = self.memory.take() {
            let _ = sys::close(h);
        }
    }
}
struct Surface {
    window: u32,
    /// Which `Configure` it was made for; the first is 0.
    generation: u32,
    /// Which of the window's surfaces this is: 0 for the one `CreatedShared` or `Configure` brought, then those
    /// `AddSurface` added.
    index: u32,
    width: u32,
    height: u32,
    memory: Handle,
    at: u64,
    size: u64,
}
impl Surface {
    /// Makes a surface, and returns it with the capability for its client.
    fn new(window: u32, generation: u32, index: u32, width: u32, height: u32) -> Result<(Self, Handle), Error> {
        // Whole 16 KiB granules, which is all an Apple GPU imports (Honeykrisp's host-memory import), so a GPU app
        // copies its frames into the surface on the GPU. Contiguous memory is granule-aligned; fragmented memory falls
        // back to ordinary pages, which a GPU can't import. Clients take a surface from the pixels' size up to this.
        let size = (width as u64 * height as u64 * 4).next_multiple_of(16384);
        let memory = sys::mem_create(size, dross_abi::vm::CONTIGUOUS).or_else(|_| sys::mem_create(size, 0))?;
        let at = match sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ) {
            Ok(at) => at,
            Err(e) => {
                let _ = sys::close(memory);
                return Err(e);
            }
        };
        let surface = Self {
            window,
            generation,
            index,
            width,
            height,
            memory,
            at,
            size,
        };
        // DUPLICATE too: a GPU app imports the surface by sending the GPU owner a duplicate of it
        // (native-agx's BoImport), which the kernel refuses for a handle without it.
        let client = sys::dup(
            memory,
            dross_abi::rights::READ
                | dross_abi::rights::WRITE
                | dross_abi::rights::MAP
                | dross_abi::rights::DUPLICATE
                | dross_abi::rights::TRANSFER,
        )?;
        Ok((surface, client))
    }
    /// Snapshots what the client wrote from the pixel numbered `at`, never scene data or addresses.
    fn read(&self, at: usize, pixels: &mut [u32]) {
        let n = self.readable(at, pixels.len());
        for (j, pixel) in pixels[..n].iter_mut().enumerate() {
            // SAFETY: inside the mapping, volatile because the client may write it at any time.
            *pixel = unsafe { (self.at as *const u32).add(at + j).read_volatile() };
        }
    }
    fn readable(&self, at: usize, count: usize) -> usize {
        count.min((self.size as usize / 4).saturating_sub(at))
    }
}
impl Frame for &Surface {
    fn read(&mut self, at: usize, pixels: &mut [u32]) {
        Surface::read(self, at, pixels);
    }
    fn read16(&mut self, at: usize, pixels: &mut [u16], x: usize, y: usize) {
        let n = self.readable(at, pixels.len());
        if n != 0 {
            // SAFETY: n pixels inside the fixed mapping and destination. No borrowed client slice;
            // convert takes its own volatile snapshots (or the equivalent MMX loads).
            unsafe {
                pixels::convert::<pixels::Memory>(Engine::best(), (self.at as *const u32).add(at), pixels.as_mut_ptr(), n, x, y)
            };
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.size);
        let _ = sys::close(self.memory);
    }
}
const MAX_PENDING: usize = 32;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseReason {
    PendingLimit(&'static str),
    Encode,
    Send(Error),
    Surface(Error),
    Attachments,
    Decode,
    Read(Error),
}
struct Connection {
    id: Client,
    channel: Handle,
    pending: VecDeque<Pending>,
    /// Input where only the latest matters, not yet sent, one per window and kind. See `hold_latest`.
    held: Vec<Packet>,
    /// How many messages the client must have read to have seen the last of those sent.
    sent_mark: u32,
    pointer_down: bool,
    first_presented: bool,
    /// Input dropped because this client stopped reading.
    dropped: u64,
    surfaces: Vec<Surface>,
    dead: bool,
    fault: Option<CloseReason>,
}
fn mark_dead(connection: &mut Connection, reason: CloseReason) {
    connection.dead = true;
    if connection.fault.is_none() {
        connection.fault = Some(reason);
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        if self.channel.0 != 0 {
            let _ = sys::close(self.channel);
        }
    }
}
/// A client slower than its input would get a backlog of states already past, then lose its connection for it.
/// Pointer motion, gamepad state, keyboard state and focus wait here instead, each new one replacing the last, until
/// the client has read everything sent to it (`release_held`). A press or release carries its own position and goes
/// through the queue in order. Returns whether `packet` is held, and so dealt with.
fn same_touch(a: &Packet, b: &Packet) -> bool {
    a.window == b.window
        && matches!((&a.message,&b.message),
        (Message::Input(Input::Touch{device:ad,id:ai,..}),Message::Input(Input::Touch{device:bd,id:bi,..})) if ad==bd&&ai==bi)
}
fn hold_latest(connection: &mut Connection, packet: &Packet) -> bool {
    if let Message::Input(Input::Touch { phase, .. }) = packet.message {
        if phase == oscar_desktop::protocol::TouchPhase::Move {
            if let Some(held) = connection.held.iter_mut().find(|p| same_touch(p, packet)) {
                *held = packet.clone();
            } else {
                connection.held.push(packet.clone());
            }
            return true;
        }
        connection.held.retain(|p| !same_touch(p, packet));
        return false;
    }
    match packet.message {
        Message::Input(Input::Pointer { down, .. }) if down != connection.pointer_down => {
            connection.pointer_down = down;
            // This one says where the pointer is now, for this window.
            let same = |m: &Packet| {
                m.window == packet.window
                    && matches!(m.message, Message::Input(Input::Pointer { .. }))
            };
            connection.held.retain(|m| !same(m));
            return false;
        }
        Message::Input(
            Input::Pointer { .. } | Input::Gamepad { .. } | Input::KeyboardState { .. },
        )
        | Message::Focus(_)
        | Message::InputContext { .. }
        | Message::TextReply(_) => {}
        _ => return false,
    }
    let kind = core::mem::discriminant(&packet.message);
    let input = |m: &Message| match m {
        Message::Input(input) => Some(core::mem::discriminant(input)),
        _ => None,
    };
    let held = connection.held.iter_mut().find(|m| {
        m.window == packet.window && core::mem::discriminant(&m.message) == kind && input(&m.message) == input(&packet.message)
    });
    match held {
        Some(held) => *held = packet.clone(),
        None => connection.held.push(packet.clone()),
    }
    true
}
/// Past the limit input gets dropped, but a client must still end up with the true state: no button or key left down
/// because its release was lost. So a button change or key release waits with what's held, sent after the client has
/// read everything before it. A window can hear a release with no press before it. Returns whether it's held.
fn hold_past_limit(
    connection: &mut Connection,
    packet: &Packet,
    send: &mut impl FnMut(Handle, &[u8], &[Handle]) -> Result<(), Error>,
) -> bool {
    let key = match packet.message {
        Message::Input(Input::SecondaryPress { .. }) => {
            connection.held.retain(|m| m.window != packet.window || !matches!(m.message, Message::Input(Input::SecondaryRelease { .. })));
            return false;
        }
        Message::Input(Input::Pointer { .. } | Input::Touch { .. } | Input::SecondaryRelease { .. }) => None,
        Message::Input(Input::Key {
            usage,
            logical,
            state,
            ..
        }) => Some((usage, logical, state)),
        _ => return false,
    };
    let same_key = |m: &Packet, usage: u8, logical: Key| {
        m.window == packet.window
            && matches!(m.message, Message::Input(Input::Key { usage: u, logical: l, .. }) if u == usage && l == logical)
    };
    if let Some((usage, logical, KeyState::Press)) = key {
        // Pressed again: whatever comes next says what's true, and the old release would arrive after this.
        connection.held.retain(|m| !same_key(m, usage, logical));
    }
    if connection.pending.len() >= MAX_PENDING {
        flush_with(connection, send);
    }
    if connection.dead || connection.pending.len() < MAX_PENDING {
        return false;
    }
    match key {
        Some((usage, logical, KeyState::Release)) => {
            connection.held.retain(|m| !same_key(m, usage, logical))
        }
        Some(_) => return false,
        None => {}
    }
    connection.held.push(packet.clone());
    true
}
/// Sends what's held to a client that has caught up.
fn release_held(
    connection: &mut Connection,
    progress: &mut impl FnMut(Handle) -> (u32, u32),
    send: &mut impl FnMut(Handle, &[u8], &[Handle]) -> Result<(), Error>,
) {
    if connection.dead || connection.held.is_empty() || !connection.pending.is_empty() {
        return;
    }
    // Caught up means it has read what this sent last, not that its queue is empty: a client presenting all
    // the time has a FrameDone unread whenever this looks, and would never hear anything held.
    // results/rv64-usb-hotplug-20261106/deck2/log.txt
    let (read, mut queued) = progress(connection.channel);
    if (read.wrapping_sub(connection.sent_mark) as i32) < 0 {
        return;
    }
    while let Some(packet) = connection.held.first() {
        let Ok(encoded) = packet.encode() else {
            mark_dead(connection, CloseReason::Encode);
            return;
        };
        match send(connection.channel, &encoded, &[]) {
            Ok(()) => {
                connection.held.remove(0);
                queued += 1;
                connection.sent_mark = read.wrapping_add(queued);
            }
            Err(Error::ShouldWait) => return,
            Err(error) => {
                mark_dead(connection, CloseReason::Send(error));
                return;
            }
        }
    }
}
fn queue(connections: &mut [Connection], out: Vec<Delivery>) {
    queue_with(connections, out, &mut sys::channel_write);
}
/// What a seat input caused, numbered with it (crate::trace).
fn queue_input(connections: &mut [Connection], mut out: Vec<Delivery>, input: u32) {
    for delivery in &mut out {
        crate::trace::number(&mut delivery.packet, input);
    }
    queue(connections, out);
}
fn queue_with(
    connections: &mut [Connection],
    out: Vec<Delivery>,
    send: &mut impl FnMut(Handle, &[u8], &[Handle]) -> Result<(), Error>,
) {
    for delivery in out {
        if let Some(c) = connections
            .iter_mut()
            .find(|c| c.id == delivery.client && !c.dead)
            && !hold_latest(c, &delivery.packet)
            && !hold_past_limit(c, &delivery.packet, send)
            && pending_room_with(c, send, delivery_kind(&delivery.packet.message))
        {
            let shape = match delivery.packet.message {
                Message::CreatedShared { width, height } => Some((0, 0, width, height)),
                Message::Configure {
                    generation,
                    width,
                    height,
                } => Some((generation, 0, width, height)),
                // Like the window's newest first surface.
                Message::SurfaceAdded { index } => c
                    .surfaces
                    .iter()
                    .filter(|s| s.window == delivery.packet.window && s.index == 0)
                    .max_by_key(|s| s.generation)
                    .map(|s| (s.generation, index, s.width, s.height)),
                _ => None,
            };
            let memory = match shape {
                Some((generation, index, width, height)) => {
                    match Surface::new(delivery.packet.window, generation, index, width, height) {
                        Ok((surface, client)) => {
                            c.surfaces.push(surface);
                            Some(client)
                        }
                        Err(error) => {
                            mark_dead(c, CloseReason::Surface(error));
                            continue;
                        }
                    }
                }
                None => None,
            };
            if matches!(delivery.packet.message, Message::Closed) {
                c.surfaces.retain(|s| s.window != delivery.packet.window);
            }
            c.pending.push_back(Pending {
                packet: delivery.packet,
                memory,
            });
        }
    }
}
fn delivery_kind(message: &Message) -> &'static str {
    match message {
        Message::Input(Input::Gamepad { .. }) => "gamepad",
        Message::Input(Input::KeyboardState { .. }) => "keyboard-state",
        Message::Input(Input::Key { .. }) => "key",
        Message::Text(_) => "text",
        Message::Preedit(_) => "preedit",
        Message::Input(Input::Pointer { .. } | Input::Touch { .. }) => "pointer",
        Message::TextEdit(_) => "key",
        Message::Input(Input::Wheel { .. }) => "wheel",
        Message::Input(Input::SecondaryPress { .. } | Input::SecondaryRelease { .. }) => "pointer",
        Message::FrameDone => "frame-done",
        Message::Focus(_) => "focus",
        _ => "protocol",
    }
}
fn pending_room_with(
    connection: &mut Connection,
    send: &mut impl FnMut(Handle, &[u8], &[Handle]) -> Result<(), Error>,
    kind: &'static str,
) -> bool {
    // The Seat batch can exceed the pending limit while its peer is writable.
    // First attempt the same bounded nonblocking flush used by the main loop.
    if connection.pending.len() >= MAX_PENDING {
        flush_with(connection, send);
    }
    if connection.dead {
        return false;
    }
    if connection.pending.len() >= MAX_PENDING {
        // A program that stopped reading loses input, not its windows. Protocol replies can't be dropped.
        if matches!(kind, "key" | "text" | "preedit" | "pointer" | "wheel") {
            if connection.dropped.is_multiple_of(256) {
                dross_rt::println!("windowd: client {} isn't reading; dropping input ({kind}), {} so far", connection.id, connection.dropped + 1);
            }
            connection.dropped += 1;
        } else {
            mark_dead(connection, CloseReason::PendingLimit(kind));
        }
        return false;
    }
    true
}
fn flush_with(
    connection: &mut Connection,
    send: &mut impl FnMut(Handle, &[u8], &[Handle]) -> Result<(), Error>,
) {
    while let Some(pending) = connection.pending.front() {
        let encoded = match pending.packet.encode() {
            Ok(bytes) => bytes,
            Err(_) => {
                mark_dead(connection, CloseReason::Encode);
                break;
            }
        };
        let handles = pending.memory.as_slice();
        match send(connection.channel, &encoded, handles) {
            Ok(()) => {
                crate::trace::delivered(&pending.packet, connection.id);
                let mut sent = connection.pending.pop_front().unwrap();
                sent.memory = None;
            }
            Err(Error::ShouldWait) => break,
            Err(error) => {
                mark_dead(connection, CloseReason::Send(error));
                break;
            }
        }
    }
}

/// Copies text out of memory a client offered, which it could still be writing.
fn read_text(memory: Handle, len: u32) -> Option<Vec<u8>> {
    let len = len as u64;
    if len as usize > MAX_CLIPBOARD || sys::mem_size(memory).ok()? < len {
        return None;
    }
    let mut text = Vec::new();
    text.try_reserve_exact(len as usize).ok()?;
    if len == 0 {
        return Some(text);
    }
    let at = sys::vm_map(
        memory,
        0,
        len.next_multiple_of(4096),
        0,
        dross_abi::vm::READ,
    )
    .ok()?;
    for i in 0..len {
        // SAFETY: inside the mapping just made; volatile because the client can write it at any moment.
        text.push(unsafe { ((at + i) as *const u8).read_volatile() });
    }
    let _ = sys::vm_unmap(at, len.next_multiple_of(4096));
    Some(text)
}
/// New memory holding this text, for a client to read. `None` if it's empty or can't be made.
fn memory_with(text: &[u8]) -> Option<Handle> {
    if text.is_empty() {
        return None;
    }
    let size = (text.len() as u64).next_multiple_of(4096);
    let memory = sys::mem_create(size, 0).ok()?;
    let Ok(at) = sys::vm_map(
        memory,
        0,
        size,
        0,
        dross_abi::vm::READ | dross_abi::vm::WRITE,
    ) else {
        let _ = sys::close(memory);
        return None;
    };
    // SAFETY: the mapping just made holds at least this many bytes, and nothing else has it yet.
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), at as *mut u8, text.len()) };
    let _ = sys::vm_unmap(at, size);
    Some(memory)
}
/// What a launcher hears when its hot key is pressed.
pub const LAUNCHER_HOT_KEY: &[u8] = b"HOTK";
/// What it sends, with one channel endpoint, to connect a new client.
pub const LAUNCHER_CONNECT: &[u8] = b"CONN";
/// The same, for a client whose windows open centered.
pub const LAUNCHER_CONNECT_CENTERED: &[u8] = b"CENT";
/// The same, for the system's own windows: centered, above everything and modal to it all (the power dialog).
pub const LAUNCHER_CONNECT_SYSTEM: &[u8] = b"SYSC";
/// What a launcher hears when the power key asks for the power dialog (a press on a computer, a hold on a phone).
pub const LAUNCHER_POWER_KEY: &[u8] = b"PWRK";
pub const LAUNCHER_CONNECT_APP: &[u8] = b"APPC";
pub const LAUNCHER_ACTIVATE: &[u8] = b"ACTV";
/// What a launcher sends for Home to show: a line for each program it offers, `COMMAND<tab>NAME`.
pub const LAUNCHER_APPS: &[u8] = b"APPS";
/// What it hears, with a command from that list, when the program is tapped on Home.
pub const LAUNCHER_OPEN: &[u8] = b"OPEN";
/// What it hears once, as this server starts: then how many surfaces a shared window may have (u32), which it passes
/// on to the programs it starts as `window-surfaces`, so they ask for more (`AddSurface`) only of a server that has
/// them. A server before this sends nothing, and a launcher before this leaves it unread.
pub const LAUNCHER_SURFACES: &[u8] = b"SURF";
/// Also heard once at start: this server takes `Understands`, and tells a client that sends it what it adjusted
/// (`Adjusted`); others' windows are made to fit silently. The launcher passes it on as `window-adjusted`.
pub const LAUNCHER_ADJUSTS: &[u8] = b"ADJU";
/// Also heard once at start: this server takes `Cursor::Hidden`, and sends `SecondaryRelease` to a client that
/// `UNDERSTANDS_SECONDARY`. The launcher passes it on as `window-pointer`.
pub const LAUNCHER_POINTER: &[u8] = b"PNTR";
/// The reply to a launcher's sync request (`CLOS` with an invalid-UTF-8 tag and the run's
/// nonce): `SYNC` and the echoed request body. A launcher waiting for its matching nonce knows
/// every reply to an earlier launcher run has passed.
pub const LAUNCHER_SYNC: &[u8] = b"SYNC";
/// The explicit SYNC-capability marker in the launcher handshake. It is an `OPEN` message with an
/// impossible command: an older launcher's `heard` accepts it (and queues nothing that matches a
/// program), whereas an unknown message type would make its start-reply read return `InvalidArgs`.
/// Keep equal to `desktop/launcher/src/handshake.rs`'s `LAUNCHER_SYNC_CAP`.
pub const LAUNCHER_SYNC_CAP: &[u8] = b"OPEN\0dross-sync-capability";

/// Sends the launcher handshake: the capability messages, including [`LAUNCHER_SYNC_CAP`].
/// Sent after the first successfully presented frame, and again in answer to a launcher run's
/// sync request (a launcher restarted against this running server missed the first set).
fn send_launcher_capabilities(channel: Handle) {
    let mut surfaces = LAUNCHER_SURFACES.to_vec();
    surfaces.extend_from_slice(&MAX_SURFACES.to_le_bytes());
    let _ = sys::channel_write(channel, &surfaces, &[]);
    let _ = sys::channel_write(channel, LAUNCHER_ADJUSTS, &[]);
    let _ = sys::channel_write(channel, LAUNCHER_SYNC_CAP, &[]);
    let _ = sys::channel_write(channel, LAUNCHER_POINTER, &[]);
}

/// The wall clock from the boot's epoch, for the touch shell's status bar.
struct BootStatus {
    boot_epoch: Option<u64>,
}
impl StatusSource for BootStatus {
    fn wall_time(&mut self) -> Option<u64> {
        self.boot_epoch.map(|epoch| epoch.saturating_add(sys::clock() / 1_000_000_000))
    }
}
/// Requests normal application close while the window server keeps serving frames.
pub const LAUNCHER_CLOSE_APPS: &[u8] = b"QUIT";
/// What a launcher sends, with an app's name, to close that app's windows as their close buttons do; the answer is
/// `CLOS` and 1 if it had a window, 0 if not.
pub const LAUNCHER_CLOSE_APP: &[u8] = b"CLOS";
/// The status tray's channel is the optional bootstrap handle `tray`, which stays open for the whole session: init
/// runs the tray as a service and gives each of its runs the other end again. The tray sends `TRAY_CLEAR` when it
/// starts, then `TRAY_ICON` and `TRAY_CONNECT`, and hears `TRAY_PRESSED`.
/// Takes every icon away: what a new run of the tray sends first, as the last one's are no longer kept up to date.
pub const TRAY_CLEAR: &[u8] = b"CLER";
/// Then an icon's number (u32) and its 16 by 16 pixels (u32 each, top row first), or the number alone to take it away.
pub const TRAY_ICON: &[u8] = b"ICON";
/// With one channel endpoint: a connection for a panel, whose window opens above the tray with no taskbar button.
pub const TRAY_CONNECT: &[u8] = b"CONN";
/// What the tray's program hears when an icon is pressed: then the icon's number (u32), or `CLOCK_PRESS` for the clock.
pub const TRAY_PRESSED: &[u8] = b"PRES";
const TRAY_ICON_BYTES: usize = 8 + 16 * 16 * 4;
/// What the holder of the optional `screenshot` channel sends for a picture of the screen, and what the answer starts
/// with: then the width and height (u32 each), with one memory capability holding that many pixels, a u32 each, top row
/// first. It's the scene as the server composes it, pointer and all, whatever draws the display. For tests.
pub const SCREENSHOT: &[u8] = b"SHOT";
/// From the same channel: a press and release of the pointer's button at this place (i32 x, then y, in the server's own
/// pixels), as if from the seat. A test on a machine nobody is at has no other hand. No answer.
pub const SCREENSHOT_CLICK: &[u8] = b"CLIK";
/// From the same channel: then a program's command (`quake`), which the launcher starts as if it were tapped on Home.
/// A test's way to open a program on a machine nobody is at. No answer.
pub const SCREENSHOT_OPEN: &[u8] = b"STRT";
/// What a tray message asks for.
enum TrayRequest {
    Clear,
    Icon(u32, Option<Canvas>),
    Connect,
}
/// Anything else is not what the tray's program sends, and ends its channel.
fn tray_request(bytes: &[u8], handles: usize) -> Option<TrayRequest> {
    match (bytes.len(), handles) {
        (4, 1) if bytes == TRAY_CONNECT => Some(TrayRequest::Connect),
        (4, 0) if bytes == TRAY_CLEAR => Some(TrayRequest::Clear),
        (8 | TRAY_ICON_BYTES, 0) if bytes[..4] == *TRAY_ICON => {
            let id = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            let icon = if bytes.len() == 8 {
                None
            } else {
                let mut icon = Canvas::new(16, 16).ok()?;
                for (pixel, value) in icon.pixels_mut().iter_mut().zip(bytes[8..].chunks_exact(4)) {
                    *pixel = u32::from_le_bytes(value.try_into().unwrap()) & 0xff_ffff;
                }
                Some(icon)
            };
            Some(TrayRequest::Icon(id, icon))
        }
        _ => None,
    }
}
const LAUNCHER_BIT: u64 = 62;

/// A setting from settingsd, as the server, key repeat and the pointer take it.
fn apply(setting: Setting, server: &mut Server, repeat: &mut KeyRepeat, pointer: &mut SeatPointer) {
    match setting {
        // Checked already: the name is one this build knows.
        Setting::TimeZone(name) => {
            server.set_time_zone(name);
        }
        Setting::TwelveHour(on) => server.set_twelve_hour(on),
        Setting::Layouts(names) => server.set_layouts(names),
        Setting::RepeatDelayMs(ms) => repeat.set_delay_ms(ms),
        Setting::RepeatRate(rate) => repeat.set_rate(rate),
        Setting::PointerSpeed(speed) => pointer.set_speed(speed),
        Setting::NaturalScroll(on) => pointer.set_natural_scroll(on),
    }
}
const MAX_CONNECTIONS: usize = 32;

/// Adds a client on this channel, unless there are too many, and then closes it.
fn connect(
    connections: &mut Vec<Connection>,
    next: &mut Client,
    notify: Handle,
    channel: Handle,
) -> bool {
    let id = *next;
    *next += 1;
    let live = connections.iter().filter(|c| !c.dead).count();
    let bit = 1 + (id as u64 % (LAUNCHER_BIT - 1));
    if live >= MAX_CONNECTIONS || sys::channel_bind(channel, notify, 1 << bit).is_err() {
        let _ = sys::close(channel);
        return false;
    }
    connections.push(Connection {
        id,
        channel,
        pending: VecDeque::new(),
        held: Vec::new(),
        sent_mark: 0,
        pointer_down: false,
        first_presented: false,
        dropped: 0,
        surfaces: Vec::new(),
        dead: false,
        fault: None,
    });
    true
}

/// Sustained drawing, for the power coordinator's CPU policy (user/powerd/src/cpu_performance.rs): a frame less than
/// `FRAME_GAP_NS` after the one before is an animation, a scroll or a game, reported as "drew" at most every
/// `REPORT_NS`; a lone frame (a caret's blink every 530 ms, a clock's minute) isn't. Input is reported apart ("used").
#[derive(Default)]
struct Drawing {
    last_frame: u64,
    sent: u64,
}
impl Drawing {
    const FRAME_GAP_NS: u64 = 100_000_000;
    /// Within powerd's hold (1.5 s), with room for a late report.
    const REPORT_NS: u64 = 250_000_000;
    /// A frame drawn at `now`: whether to report it.
    fn frame(&mut self, now: u64) -> bool {
        let sustained = self.last_frame != 0 && now.saturating_sub(self.last_frame) < Self::FRAME_GAP_NS;
        self.last_frame = now;
        let due = self.sent == 0 || now.saturating_sub(self.sent) >= Self::REPORT_NS;
        if sustained && due {
            self.sent = now;
        }
        sustained && due
    }
}

/// Tell the power coordinator of input (the display's idle policy, and the CPU's hold), at most once a second. Called
/// before the input is handed on: a program woken later runs after the coordinator.
fn report_activity(activity: Option<Handle>, sent: &mut u64) {
    let Some(channel) = activity else { return };
    let now = sys::clock();
    if now.saturating_sub(*sent) >= 1_000_000_000 || *sent == 0 {
        *sent = now;
        let _ = sys::channel_write(channel, b"used", &[]);
    }
}

/// A touch frame's time from its driver's report (`TouchFrame::time`) to this read of the seat, a log line per
/// window of frames (oscar_desktop::latency; dross/phone/touch_latency.py reads them).
fn note_touch(samples: &mut oscar_desktop::latency::Samples, input: &Input) {
    if let Input::TouchFrame { time, cancel: false, .. } = *input
        && let Some(s) = samples.add(time, sys::clock())
    {
        dross_rt::println!("windowd: touch report-to-seat us p50 {} p95 {} max {} over {} frames", s.p50, s.p95, s.max, s.frames);
    }
}

// How many seat messages one loop reads. Enough that a fast mouse can't outrun it.
const SEAT_BATCH: usize = 256;

fn scale_input(input: Input, scale: u32) -> Input {
    let scale = scale as i32;
    match input {
        Input::Touch {
            device,
            id,
            x,
            y,
            phase,
            time,
        } => Input::Touch {
            device,
            id,
            x: x.div_euclid(scale),
            y: y.div_euclid(scale),
            phase,
            time,
        },
        Input::TouchFrame {
            device,
            time,
            count,
            mut contacts,
            cancel,
        } => {
            for c in &mut contacts[..count as usize] {
                c.x = c.x.div_euclid(scale);
                c.y = c.y.div_euclid(scale);
            }
            Input::TouchFrame {
                device,
                time,
                count,
                contacts,
                cancel,
            }
        }
        Input::Pointer { x, y, down } => Input::Pointer {
            x: x.div_euclid(scale),
            y: y.div_euclid(scale),
            down,
        },
        Input::Wheel { x, y, delta } => Input::Wheel {
            x: x.div_euclid(scale),
            y: y.div_euclid(scale),
            delta,
        },
        // A seat's SecondaryPress has no place to scale.
        other => other,
    }
}

/// Collapse motion while preserving the position of every button transition.
#[derive(Default)]
struct SeatInput {
    down: bool,
    motion: Option<Input>,
}
impl SeatInput {
    fn push(&mut self, input: Input, mut deliver: impl FnMut(Input)) {
        if let Input::Pointer { down, .. } = input {
            if down == self.down {
                self.motion = Some(input);
            } else {
                self.flush(&mut deliver);
                self.down = down;
                deliver(input);
            }
        } else {
            self.flush(&mut deliver);
            deliver(input);
        }
    }
    fn flush(&mut self, mut deliver: impl FnMut(Input)) {
        if let Some(motion) = self.motion.take() {
            deliver(motion);
        }
    }
}

/// Says that a seat writer started a run, and what that let go of.
fn report_reset(reset: Reset) {
    dross_rt::println!(
        "windowd: seat writer {:08x} run {}: released {} held",
        reset.writer,
        reset.run,
        reset.released
    );
}

/// Why the seat stopped being read.
enum SeatEnd {
    /// No writer is left, nor init holding it for the next run: what they held is released, and the server goes on.
    Closed(usize),
    /// What isn't input: the seat's owner is broken, and so is this server.
    Malformed,
}

/// Reads what's waiting on the seat and hands it on as input, each writer's new run first as releases of what its
/// earlier runs held. `deadline` as `read` takes it. Ok once nothing is waiting, or after `batch` packets.
fn read_seat(
    input: Handle,
    bytes: &mut [u8],
    deadline: u64,
    batch: usize,
    writers: &mut SeatWriters,
    pointer: &mut dyn FnMut(Message) -> Result<Option<Input>, NotInput>,
    deliver: &mut dyn FnMut(Input),
) -> Result<(), SeatEnd> {
    for _ in 0..batch {
        let n = match read(input, bytes, deadline) {
            Ok(n) => n,
            Err(e) if idle(e) => return Ok(()),
            Err(Error::PeerClosed) => {
                let released = writers.close(|m| {
                    if let Ok(Some(input)) = pointer(m) {
                        deliver(input)
                    }
                });
                return Err(SeatEnd::Closed(released));
            }
            Err(_) => return Err(SeatEnd::Malformed),
        };
        let packet = Packet::decode(&bytes[..n]).map_err(|_| SeatEnd::Malformed)?;
        let mut malformed = false;
        let reset = writers.take(packet, |m| match pointer(m) {
            Ok(Some(input)) => deliver(input),
            Ok(None) => {}
            Err(NotInput) => malformed = true,
        });
        if let Some(reset) = reset {
            report_reset(reset);
        }
        if malformed {
            return Err(SeatEnd::Malformed);
        }
    }
    Ok(())
}

/// Seat input read on its own thread, for a display with a hardware cursor. The
/// pointer reaches the display without waiting for a frame; everything goes on to
/// the main loop in order through this queue.
struct SeatThread {
    queue: Mutex<VecDeque<Input>>,
    /// The seat sent what isn't input.
    failed: AtomicBool,
    cursor: Handle,
    shape: AtomicU32,
    /// The pointer's place, and the speed and scroll direction the main loop sets.
    pointer: Mutex<SeatPointer>,
}
impl SeatThread {
    fn start(input: Handle, cursor: Handle, notify: Handle, width: u32, height: u32) -> Arc<Self> {
        let thread = Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            failed: AtomicBool::new(false),
            cursor,
            shape: AtomicU32::new(0),
            pointer: Mutex::new(SeatPointer::new(width, height)),
        });
        let seat = thread.clone();
        spawn_thread(Box::new(move || {
            let mut bytes = vec![0; MAX_PACKET];
            let mut writers = SeatWriters::default();
            let mut deliver = |event: Input| {
                if let Input::Pointer { x, y, .. } = event {
                    seat.move_cursor((x, y));
                }
                seat.queue.lock().push_back(event);
                let _ = sys::notify_signal(notify, 1);
            };
            // The pointer starts in the middle, so that a wheel before any move finds the right window.
            let place = seat.pointer.lock().place();
            deliver(place);
            let mut pointer = |m| seat.pointer.lock().input(m);
            let end = loop {
                if let Err(end) =
                    read_seat(input, &mut bytes, dross_rt::FOREVER, 1, &mut writers, &mut pointer, &mut deliver)
                {
                    break end;
                }
            };
            match end {
                SeatEnd::Closed(released) => {
                    dross_rt::println!("windowd: the seat closed; released {released} held; going on without it");
                    let _ = sys::close(input);
                }
                SeatEnd::Malformed => {
                    seat.failed.store(true, Ordering::Release);
                    let _ = sys::notify_signal(notify, 1);
                }
            }
        }));
        thread
    }
    fn move_cursor(&self, (x, y): (i32, i32)) {
        // A full channel drops this one; the display keeps only the newest anyway.
        let _ = sys::channel_write(self.cursor, &crate::present::encode_cursor(self.shape.load(Ordering::Relaxed), x, y), &[]);
    }
    /// The pointer's shape comes from the window server, on the main loop.
    fn set_shape(&self, shape: u32) {
        if self.shape.swap(shape, Ordering::Relaxed) != shape {
            let place = self.pointer.lock().place();
            if let Input::Pointer { x, y, .. } = place {
                self.move_cursor((x, y));
            }
        }
    }
}
/// How a compositor starts threads: a native one here, unless a hosted adapter says otherwise.
pub static SPAWN_THREAD: AtomicUsize = AtomicUsize::new(0);
fn spawn_thread(work: Box<dyn FnOnce() + Send>) {
    let spawn = SPAWN_THREAD.load(Ordering::Relaxed);
    if spawn != 0 {
        // SAFETY: only ever stored from a function of this type.
        let spawn: fn(Box<dyn FnOnce() + Send>) = unsafe { core::mem::transmute(spawn) };
        spawn(work);
    } else {
        dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, work).expect("seat thread").detach();
    }
}

/// FrameDones held back for a renderer on its own thread, where nothing else limits how fast presents are read.
/// A renderer that blocks the main loop on the flip is paced by that, and they go straight out: holding them across
/// the flip would run the client's frame, the composite and the flip one after another, and miss every other vblank
/// (`results/stability/main-9521565a/mac/`).
#[derive(Default)]
struct HeldFrames {
    read: Vec<Delivery>,
    paced: bool,
    done: Vec<Delivery>,
}
impl HeldFrames {
    /// Keeps the FrameDones among a request's answers and returns the rest.
    fn hold(&mut self, out: Vec<Delivery>) -> Vec<Delivery> {
        if !self.paced {
            return out;
        }
        let (frames, rest): (Vec<_>, Vec<_>) = out.into_iter().partition(|d| matches!(d.packet.message, Message::FrameDone));
        self.read.extend(frames);
        rest
    }
    fn scene_taken(&mut self) {
        self.done.append(&mut self.read);
    }
}
/// A renderer thread's way to the display.
#[derive(Clone, Copy)]
pub struct Flipper {
    present: Option<Handle>,
    notify: Handle,
}
impl Flipper {
    /// Show a scanout surface the renderer finished. Returns at the vblank.
    pub fn flip(&self, buffer: u32) {
        request_present(self.present, &crate::present::Request::Flip { buffer });
    }
    /// Wake the main loop, which may have a frame waiting for the renderer.
    pub fn wake(&self) {
        let _ = sys::notify_signal(self.notify, 1);
    }
}
fn request_present(present: Option<Handle>, request: &crate::present::Request) {
    let Some(channel) = present else {
        return;
    };
    let mut request_bytes = [0; crate::present::MAX_REQUEST];
    let n = crate::present::encode(request, &mut request_bytes)
        .unwrap();
    sys::channel_write(channel, &request_bytes[..n], &[]).expect("present request");
    let mut response = [0; 8];
    let (n, handles) = sys::channel_read(channel, &mut response, &mut [], sys::after_ms(2000))
        .expect("bounded present completion");
    assert_eq!((n, handles), (8, 0));
    assert_eq!(
        u32::from_le_bytes(response[..4].try_into().unwrap()),
        crate::present::MAGIC
    );
    assert_eq!(
        i32::from_le_bytes(response[4..].try_into().unwrap()),
        0,
        "GPU present completion"
    );
}

pub struct Display {
    present: Option<Handle>,
    /// A display driver's scanout surface, where there is no firmware display (five's gpud, a VM's display): drawn into
    /// directly, and shown with the scanout channel's PRESENT after each frame.
    scanout: Option<crate::scanout::Scanout>,
    notify: Handle,
    frames: HeldFrames,
    offset: u64,
    bytes: u64,
    at: *mut u32,
    stride: usize,
    format: bootinfo::PixelFormat,
    /// A display pixel's size: 32 bits in `format`'s order, or RGB565 (radeond on the VAIO's 18-bit panel), which `at`
    /// then holds as 16-bit pixels, `stride` counting them.
    pixel: Format,
    width: u32,
    height: u32,
    scale: u32,
}
impl Display {
    /// Where a compositor can draw directly: an uploaded staging surface, which is cached memory. A real
    /// framebuffer is uncached, so reading it to blend would cost more than the copy this saves.
    pub fn compose_memory(&self) -> Option<*mut u32> {
        (self.present.is_some()
            && self.format == bootinfo::PixelFormat::Bgr
            && self.pixel == Format::Xrgb8888
            && self.stride == self.width as usize)
            .then_some(self.at)
    }
    fn scanout_pixel(&self, pixel: u32) -> u32 {
        if self.format == bootinfo::PixelFormat::Bgr { return pixel; }
        self.format.pixel((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8)
    }
    pub fn present(&mut self, canvas: &Canvas) {
        self.present_damage(canvas, &[canvas.bounds()]);
    }
    /// Copies only what changed: writing to the framebuffer is the slowest step of a frame.
    pub fn present_damage(&mut self, canvas: &Canvas, damage: &[Rect]) {
        assert_eq!(
            (canvas.width() * self.scale, canvas.height() * self.scale),
            (self.width, self.height)
        );
        // Composed in place (`compose_memory`): nothing to copy.
        let composed = canvas.format() == Format::Xrgb8888 && core::ptr::eq(canvas.pixels().as_ptr(), self.at as *const u32);
        if !composed {
            self.write_rects(canvas, damage);
        }
        crate::trace::copied(damage, canvas.bounds());
        self.show();
        if self.present.is_some() {
            let damage: Vec<_> = damage
                .iter()
                .map(|r| r.intersect(canvas.bounds()))
                .map(|r| {
                    Rect::new(
                        r.x * self.scale as i32,
                        r.y * self.scale as i32,
                        r.w * self.scale,
                        r.h * self.scale,
                    )
                })
                .collect();
            let ranges = crate::present::damage_ranges(
                &damage,
                self.width,
                self.height,
                self.stride as u64,
                self.offset,
                self.bytes,
            )
            .expect("staging damage bounds");
            self.submit(ranges);
        }
    }
    /// Writes these rectangles of `canvas`, the display's size, to the display.
    fn write_rects(&self, canvas: &Canvas, rects: &[Rect]) {
        let width = canvas.width() as usize;
        dross_rt::io::device_fence();
        for rect in rects {
            let rect = rect.intersect(canvas.bounds());
            let (x, w) = (rect.x as usize, rect.w as usize);
            for y in rect.y as usize..rect.y as usize + rect.h as usize {
                let start = y * width + x;
                match (self.scale, self.pixel, canvas.pixels16()) {
                    // SAFETY: the canvas is the display's size: the row is inside the validated display mapping.
                    (1, Format::Rgb565, Some(pixels)) => unsafe {
                        let row = &pixels[start..start + w];
                        pixels::copy16::<Device>(Engine::best_copy(), row.as_ptr(), self.at16().add(y * self.stride + x), w)
                    },
                    (1, _, None) => self.row(&canvas.pixels()[start..start + w], x, y),
                    _ => self.row_scaled(canvas, x, y, w),
                }
            }
        }
        dross_rt::io::device_fence();
    }
    fn at16(&self) -> *mut u16 {
        self.at as *mut u16
    }
    /// 32-bit pixels to the display's row `y` from `x`, one display pixel each: copied, converted to RGB565 (dithered
    /// at their place on the screen) or to `format`'s order. With MMX where the CPU has it (pixels::Engine).
    fn row(&self, row: &[u32], x: usize, y: usize) {
        assert!(x + row.len() <= self.width as usize && y < self.height as usize);
        let (engine, to) = (Engine::best(), y * self.stride + x);
        // SAFETY: inside the display, whose stride, height and mapping main validated. This is the exclusive display
        // capability; the loops write it with volatile stores.
        unsafe {
            match self.pixel {
                Format::Rgb565 => pixels::convert::<Device>(engine, row.as_ptr(), self.at16().add(to), row.len(), x, y),
                Format::Xrgb8888 if self.format == bootinfo::PixelFormat::Bgr => {
                    pixels::copy32::<Device>(Engine::best_copy(), row.as_ptr(), self.at.add(to), row.len())
                }
                Format::Xrgb8888 => {
                    for (i, &pixel) in row.iter().enumerate() {
                        self.at.add(to + i).write_volatile(self.scanout_pixel(pixel));
                    }
                }
            }
        }
    }
    /// The canvas's row `y` from `x`, `w` pixels, each `scale` by `scale` display pixels, one at a time.
    fn row_scaled(&self, canvas: &Canvas, x: usize, y: usize, w: usize) {
        let scale = self.scale as usize;
        let start = y * canvas.width() as usize + x;
        for i in 0..w {
            let (color, narrow) = match canvas.pixels16() {
                Some(pixels) => (pixels::expand(pixels[start + i]), Some(pixels[start + i])),
                None => (canvas.pixels()[start + i], None),
            };
            for dy in 0..scale {
                for dx in 0..scale {
                    let (sx, sy) = ((x + i) * scale + dx, y * scale + dy);
                    // SAFETY: the canvas scaled by this integer exactly fits the validated display mapping.
                    unsafe {
                        match self.pixel {
                            Format::Rgb565 => self
                                .at16()
                                .add(sy * self.stride + sx)
                                .write_volatile(narrow.unwrap_or_else(|| pixels::rgb565(color, sx, sy))),
                            Format::Xrgb8888 => self.at.add(sy * self.stride + sx).write_volatile(self.scanout_pixel(color)),
                        }
                    }
                }
            }
        }
    }
    /// For a renderer on its own thread: a client hears FrameDone when the renderer takes a scene holding its
    /// pixels, so it draws at most once per update, and can draw while that scene is composed.
    pub fn pace_frames(&mut self) {
        self.frames.paced = true;
    }
    /// Everything read so far is in the scene the renderer just took.
    pub fn scene_taken(&mut self) {
        self.frames.scene_taken();
    }
    /// What a renderer on its own thread needs to show its surfaces.
    pub fn flipper(&self) -> Flipper {
        Flipper { present: self.present, notify: self.notify }
    }
    /// A scanout surface's frame is done: the driver shows it.
    fn show(&mut self) {
        if let Some(scanout) = self.scanout.as_mut()
            && let Err(error) = scanout.present_ready() {
            dross_rt::println!("windowd: scanout present failed: {error:?}");
        }
    }
    fn submit(&self, ranges: Vec<crate::present::Range>) {
        if !ranges.is_empty() {
            self.request(&crate::present::Request::Present(ranges));
        }
    }
    fn request(&self, request: &crate::present::Request) {
        request_present(self.present, request);
    }
    pub fn present_pixels(&mut self, pixels: &[u32], width: u32) {
        assert_eq!(width, self.width);
        assert_eq!(pixels.len(), self.width as usize * self.height as usize);
        dross_rt::io::device_fence();
        for (y, line) in pixels.chunks(width as usize).enumerate() {
            self.row(line, 0, y);
        }
        dross_rt::io::device_fence();
        self.show();
        if self.present.is_some() {
            let ranges = crate::present::damage_ranges(
                &[Rect::new(0, 0, self.width, self.height)],
                self.width,
                self.height,
                self.stride as u64,
                self.offset,
                self.bytes,
            )
            .expect("staging frame bounds");
            self.submit(ranges);
        }
    }
}
pub fn run(
    b: Bootstrap,
    render: impl FnMut(&mut Server, &mut Display) -> Result<(), Error>,
) -> i32 {
    run_with(b, total_pixels(sys::memory_total()), render)
}
/// The window pixels a machine of `memory` bytes allows: the usual budget, or on a machine of less than 384 MiB (the
/// Sony VAIO C1MSX has 112 MB) what a quarter of its memory holds. Each pixel is pinned three times, in this server's
/// copy, the shared surface and the program's own canvas, at 4 bytes each.
fn total_pixels(memory: u64) -> usize {
    let most = memory / 4 / (3 * 4);
    oscar_desktop::server::TOTAL_PIXELS.min(usize::try_from(most).unwrap_or(usize::MAX))
}
/// Like `run`, with a budget for window pixels in total.
pub fn run_with(
    b: Bootstrap,
    total_pixels: usize,
    mut render: impl FnMut(&mut Server, &mut Display) -> Result<(), Error>,
) -> i32 {
    run_common(b, total_pixels, None, move |server, display| {
        if server.is_dirty() {
            render(server, display)
        } else {
            Ok(())
        }
    })
}
/// A compositor may use logical window coordinates independent of a rotated
/// panel. The original physical framebuffer mapping retains its own bounds.
pub fn run_with_dimensions(
    b: Bootstrap,
    total_pixels: usize,
    logical: (u32, u32),
    mut render: impl FnMut(&mut Server, &mut Display) -> Result<(), Error>,
) -> i32 {
    run_common(b, total_pixels, Some(logical), move |server, display| {
        if server.is_dirty() {
            render(server, display)
        } else {
            Ok(())
        }
    })
}
/// Private compositor lifecycle adapter. The step runs once per event-loop
/// iteration, including when no client damage exists. It owns rendering policy
/// while this loop retains the same Server, client surfaces and connections.
pub fn run_with_dimensions_step(
    b: Bootstrap,
    total_pixels: usize,
    logical: (u32, u32),
    step: impl FnMut(&mut Server, &mut Display) -> Result<(), Error>,
) -> i32 {
    run_common(b, total_pixels, Some(logical), step)
}
fn run_common(
    b: Bootstrap,
    total_pixels: usize,
    logical: Option<(u32, u32)>,
    mut render: impl FnMut(&mut Server, &mut Display) -> Result<(), Error>,
) -> i32 {
    // No firmware display: the display driver's scanout surface is the display, at its own geometry.
    let mut scanout = match (b.handle("display"), b.handle("scanout")) {
        // Five's gpud brings Cedar up from reset before it answers (several seconds on the board).
        (None, Some(channel)) => match crate::scanout::Scanout::acquire_within(channel, 30_000) {
            Ok(scanout) => Some(scanout),
            Err(error) => {
                dross_rt::println!("windowd: no display, and the scanout refused: {error:?}");
                return 1;
            }
        },
        _ => None,
    };
    let (scanout_width, scanout_height, scanout_stride) = match &scanout {
        Some(s) => (s.dimensions().0 as u64, s.dimensions().1 as u64, s.shared_memory().2 as u64),
        None => (0, 0, 0),
    };
    let geometry = |key: &str, from_scanout: u64| if scanout.is_some() { Some(from_scanout) } else { b.value_u64(key) };
    let width: u32 = geometry("width", scanout_width)
        .expect("display width")
        .try_into()
        .expect("width");
    let height: u32 = geometry("height", scanout_height)
        .expect("display height")
        .try_into()
        .expect("height");
    let stride = geometry("stride", scanout_stride).expect("display stride");
    let format = match if scanout.is_some() { "bgr" } else { b.value("format").expect("display format") } {
        "rgb" => bootinfo::PixelFormat::Rgb,
        "bgr" => bootinfo::PixelFormat::Bgr,
        "x2r10g10b10" => bootinfo::PixelFormat::Bgr10,
        other => {
            dross_rt::println!("windowd: unsupported display format {other:?}");
            return 1;
        },
    };
    // The CPU compositor uses logical surfaces and integer replication for a high-density panel.
    // Explicit logical geometry belongs to the caller (e.g. a GPU compositor's panel rotation).
    // With explicit logical geometry, input still arrives in panel pixels: scale it
    // by the exact integer ratio if there is one (a scaled GPU compositor), else 1.
    let scale = match logical {
        Some((w, h)) if w != 0 && h != 0 && width % w == 0 && height % h == 0 && width / w == height / h => {
            (width / w) as u64
        }
        Some(_) => 1,
        None => b.value_u64("scale").unwrap_or(1),
    };
    if !(1..=4).contains(&scale)
        || !(width as u64).is_multiple_of(scale)
        || !(height as u64).is_multiple_of(scale)
    {
        dross_rt::println!("windowd: invalid display scale {scale} for {width}x{height}");
        return 1;
    }
    let scale = scale as u32;
    let (logical_width, logical_height) = logical.unwrap_or((width / scale, height / scale));
    dross_rt::println!(
        "windowd: {}x{} scale {}",
        logical_width,
        logical_height,
        scale
    );
    // The touch shell's status bar's clock; the status tray draws the rest.
    let mut status = BootStatus { boot_epoch: b.value_u64("boot-epoch").filter(|v| *v != 0) };
    let mut server = Server::new(logical_width, logical_height).expect("display dimensions");
    server.set_total_pixels(total_pixels);
    if let Some(layouts) = b.value("layout") {
        server.set_layouts(layouts);
    }
    let (len, offset) = match &scanout {
        Some(s) => (s.shared_memory().1, 0),
        None => (sys::mem_size(b.handle("display").expect("exclusive display memory")).expect("framebuffer size"),
                 b.value_u64("offset").unwrap_or(0)),
    };
    // A scanout says its pixels' format; a firmware framebuffer's are 32-bit.
    let pixel = scanout.as_ref().map_or(Format::Xrgb8888, |s| s.format());
    let Some(required) = stride
        .checked_mul(height as u64)
        .and_then(|n| n.checked_mul(pixel.bytes() as u64))
        .and_then(|n| n.checked_add(offset))
    else {
        return 1;
    };
    if stride < width as u64 || required > len || !offset.is_multiple_of(4) {
        dross_rt::println!("windowd: invalid display extent {width}x{height} stride {stride} offset {offset}, need {required} of {len} bytes");
        return 1;
    }
    let at = match &scanout {
        Some(s) => s.shared_memory().0 as u64,
        None => sys::vm_map(
            b.handle("display").unwrap(),
            0,
            len,
            0,
            dross_abi::vm::READ | dross_abi::vm::WRITE,
        )
        .expect("map framebuffer"),
    };
    dross_rt::println!(
        "windowd: display {width}x{height} stride {stride} px, offset {offset}, {} at {at:#x}, {len} bytes, {} bits, {} copies, {} conversion/fill",
        if scanout.is_some() { "scanout" } else { b.value("format").unwrap_or("?") },
        pixel.bytes() * 8,
        Engine::best_copy().name(), Engine::best().name()
    );
    let notify = sys::notify_create().expect("seat notification");
    let mut display = Display {
        present: b.handle("present"),
        scanout: scanout.take(),
        notify,
        frames: HeldFrames::default(),
        offset,
        bytes: len,
        at: (at + offset) as *mut u32,
        stride: stride as usize,
        format,
        pixel,
        width,
        height,
        scale,
    };
    // A 16-bit display gets a 16-bit screen and window copies from the CPU compositor: half their memory, and a frame's
    // copy is the display's own pixels. A compositor of its own (`logical`, the GPU's) keeps 32 bits.
    if pixel == Format::Rgb565 && logical.is_none() {
        server.set_format(Format::Rgb565).expect("a 16-bit screen");
    }
    if let Some(memory) = display.compose_memory() && (logical_width, logical_height) == (width, height) {
        // SAFETY: main validated stride, height and the mapping, which lasts as long as this program, and
        // the display writes it only through this canvas from here on.
        unsafe { server.compose_in(memory) };
    }
    if let Some(cutout) = b.value("cutout").and_then(|text| Cutout::parse(text, scale)) {
        server.set_cutout(cutout);
    }
    let input = b.handle("input").expect("trusted seat channel");
    let seat_thread = b.handle("cursor").map(|cursor| {
        server.use_hardware_cursor();
        SeatThread::start(input, cursor, notify, logical_width, logical_height)
    });
    // Without a seat thread the pointer is kept here, in the seat's pixels, as `scale_input` takes them.
    let mut pointer = SeatPointer::new(width, height);
    if seat_thread.is_none() {
        sys::channel_bind(input, notify, 1).expect("bind seat");
        // It starts in the middle, so that a wheel before any move finds the right window.
        let _ = server.input(scale_input(pointer.place(), scale));
    }
    let mut repeat = KeyRepeat::default();
    let control = b.handle("control").expect("supervisor lifetime channel");
    sys::channel_bind(control, notify, 1 << 63).expect("bind supervisor");
    let mut connections = Vec::new();
    for (name, h) in &b.handles {
        if name.starts_with("client/") {
            if connections.len() == MAX_WINDOWS {
                return 1;
            }
            let id = connections.len() as u32 + 1;
            if name == "client/keyboard" {
                server.set_input_service(id, b.value("mobile") == Some("1"));
            }
            sys::channel_bind(*h, notify, 1 << id).expect("bind client");
            connections.push(Connection {
                id,
                channel: *h,
                pending: VecDeque::new(),
                held: Vec::new(),
                sent_mark: 0,
                pointer_down: false,
                first_presented: false,
                dropped: 0,
                surfaces: Vec::new(),
                dead: false,
                fault: None,
            });
        }
    }
    // What the power key does: `%power-key=lock` for a phone, whose short press locks the screen and whose hold asks
    // for the power dialog; otherwise a press asks for it.
    if b.value("power-key") == Some("lock") {
        server.set_power_key(oscar_desktop::server::PowerKey::Lock);
    }
    // A launcher, if the session has one: it hears the hot key and hands over new connections.
    // Its capability messages are sent after the first successful present (below), so a launcher
    // that gates its first start on them does not race the initial render. A launcher that
    // predates the gate still reads them in its ACTIVATE reply loop (heard()).
    let launcher = b.handle("launcher");
    if let Some(channel) = launcher {
        sys::channel_bind(channel, notify, 1 << LAUNCHER_BIT).expect("bind launcher");
        server.set_launcher();
    }
    // `timezone`, an IANA name, until settingsd says another.
    if !server.set_time_zone(b.value("timezone").unwrap_or(oscar_desktop::timezone::DEFAULT)) {
        server.set_time_zone(oscar_desktop::timezone::DEFAULT);
    }
    let screenshot = b.handle("screenshot");
    if let Some(channel) = screenshot {
        sys::channel_bind(channel, notify, 1 << LAUNCHER_BIT).expect("bind screenshot");
    }
    // The status tray's channel, for the whole session.
    let tray = b.handle("tray").filter(|channel| sys::channel_bind(*channel, notify, 1 << LAUNCHER_BIT).is_ok());
    server.set_clock_pressable(tray.is_some());
    let mut tray_gone = false;
    // settingsd's channel. Init holds it open across settingsd's runs; without it the defaults stay.
    let mut settings = b.handle("settings").filter(|channel| sys::channel_bind(*channel, notify, 1 << LAUNCHER_BIT).is_ok());
    let mut setting_refused = false;
    let mut next_connection = connections.len() as u32 + 1;
    let mut presented = false;
    // The launcher capability messages are sent once, after the first successful present and
    // before the launcher channel is read: a new launcher's sync barrier waits for them as
    // readiness, and an older launcher sees them before the answer to its first ACTIVATE.
    let mut launcher_ready = launcher.is_none();
    let mut bytes = vec![0; MAX_PACKET];
    let mut seat = SeatInput::default();
    // The seat's writers apart, so that one starting again lets go of what it held (without a seat thread).
    let mut writers = SeatWriters::default();
    let mut seat_open = true;
    // The power coordinator's channel for the display's idle policy and the CPU's hold: "used" when input arrives, at
    // most once a second, and "drew" while frames come as an animation's do (`Drawing`).
    let activity = b.handle("activity");
    let mut activity_sent = 0u64;
    let mut drawing = Drawing::default();
    let mut touch_latency = oscar_desktop::latency::Samples::default();
    // The newest seat input's number (crate::trace), which what it causes carries to the client.
    let mut seat_number = 0u32;
    loop {
        match read(control, &mut bytes, 0) {
            Err(e) if idle(e) => {}
            Err(Error::PeerClosed) => return 0,
            _ => return 1,
        }
        // Pointer motion between button changes merges into the newest position, so a slow
        // frame can't leave the pointer trailing behind a queue of old reports.
        if let Some(thread) = &seat_thread {
            if thread.failed.load(Ordering::Acquire) {
                dross_rt::println!("windowd: the seat sent what isn't input; ending");
                return 1;
            }
            for _ in 0..SEAT_BATCH {
                let Some(input) = thread.queue.lock().pop_front() else {
                    break;
                };
                report_activity(activity, &mut activity_sent);
                note_touch(&mut touch_latency, &input);
                seat_number = crate::trace::seat(&input);
                if repeat.observe(&input, sys::clock()) {
                    seat.push(scale_input(input, scale), |input| {
                        queue_input(&mut connections, server.input(input), seat_number)
                    });
                }
            }
        } else if seat_open {
            let mut deliver = |input: Input| {
                report_activity(activity, &mut activity_sent);
                note_touch(&mut touch_latency, &input);
                seat_number = crate::trace::seat(&input);
                if repeat.observe(&input, sys::clock()) {
                    seat.push(scale_input(input, scale), |input| queue_input(&mut connections, server.input(input), seat_number));
                }
            };
            let read = read_seat(input, &mut bytes, 0, SEAT_BATCH, &mut writers, &mut |m| pointer.input(m), &mut deliver);
            match read {
                Ok(()) => {}
                // Init holds the seat open while a writer restarts, so this is the last of them gone.
                Err(SeatEnd::Closed(released)) => {
                    dross_rt::println!("windowd: the seat closed; released {released} held; going on without it");
                    let _ = sys::close(input);
                    seat_open = false;
                }
                Err(SeatEnd::Malformed) => {
                    dross_rt::println!("windowd: the seat sent what isn't input; ending");
                    return 1;
                }
            }
        }
        server.tick(sys::clock());
        if let Some(input) = repeat.due(sys::clock()) {
            report_activity(activity, &mut activity_sent);
            seat.push(input, |input| queue(&mut connections, server.input(input)));
        }
        seat.flush(|input| queue_input(&mut connections, server.input(input), seat_number));
        if let Some(thread) = &seat_thread {
            thread.set_shape(server.cursor_state().0);
        }
        if let Some(channel) = launcher {
            if server.take_launcher_request() {
                // A launcher that's behind misses a press rather than holding up the desktop.
                let _ = sys::channel_write(channel, LAUNCHER_HOT_KEY, &[]);
            }
            if server.take_power_request() {
                let _ = sys::channel_write(channel, LAUNCHER_POWER_KEY, &[]);
            }
            if let Some(command) = server.take_home_open() {
                let mut request = LAUNCHER_OPEN.to_vec();
                request.extend_from_slice(command.as_bytes());
                let _ = sys::channel_write(channel, &request, &[]);
            }
            // Not before the first frame: the launcher's sync barrier waits for the capabilities below.
            for _ in 0..(if launcher_ready { 8 } else { 0 }) {
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Ok((4, 0)) if bytes[..4] == *LAUNCHER_CLOSE_APPS => {
                        queue(&mut connections, server.request_close_apps());
                    }
                    Ok((n, 0)) if n > 4 && bytes[..4] == *LAUNCHER_CLOSE_APP => {
                        match core::str::from_utf8(&bytes[4..n]) {
                            Ok(name) => {
                                let result = server.close_app(name);
                                let found = result.is_some();
                                if let Some(out) = result {
                                    queue(&mut connections, out);
                                }
                                let _ = sys::channel_write(channel, &[b'C', b'L', b'O', b'S', u8::from(found)], &[]);
                            }
                            Err(_) => {
                                // Not an app name: the launcher's sync request, echoing its tag and nonce.
                                // A launcher run that started against this running server missed the
                                // startup capabilities, so resend them before the echoed reply.
                                send_launcher_capabilities(channel);
                                let mut reply = LAUNCHER_SYNC.to_vec();
                                reply.extend_from_slice(&bytes[4..n]);
                                let _ = sys::channel_write(channel, &reply, &[]);
                            }
                        }
                    }
                    Ok((n, 0)) if n >= 4 && bytes[..4] == *LAUNCHER_APPS => {
                        server.set_home_apps(home_apps(core::str::from_utf8(&bytes[4..n]).unwrap_or("")));
                    }
                    Ok((n, 0)) if n > 4 && bytes[..4] == *LAUNCHER_ACTIVATE => {
                        // Every start begins here, and a stopping launcher starts nothing: a launcher that asks is
                        // running again (a shipped build after a restart), so its apps are no longer being closed.
                        server.resume_apps();
                        let name = core::str::from_utf8(&bytes[4..n]).unwrap_or("");
                        let result = server.activate_app(name);
                        let found = result.is_some();
                        if let Some(out) = result {
                            queue(&mut connections, out);
                        }
                        let _ = sys::channel_write(
                            channel,
                            &[b'A', b'C', b'T', b'V', u8::from(found)],
                            &[],
                        );
                    }
                    Ok((n, 1)) if n > 4 && bytes[..4] == *LAUNCHER_CONNECT_APP => {
                        let name = core::str::from_utf8(&bytes[4..n]).unwrap_or("");
                        let id = next_connection;
                        if connect(&mut connections, &mut next_connection, notify, handles[0]) {
                            server.name_app(id, name);
                        }
                    }
                    Ok((n, 1))
                        if matches!(&bytes[..n], LAUNCHER_CONNECT | LAUNCHER_CONNECT_CENTERED | LAUNCHER_CONNECT_SYSTEM) =>
                    {
                        let id = next_connection;
                        if connect(&mut connections, &mut next_connection, notify, handles[0]) {
                            match &bytes[..n] {
                                LAUNCHER_CONNECT_CENTERED => server.set_centered(id),
                                LAUNCHER_CONNECT_SYSTEM => server.set_system(id),
                                _ => {}
                            }
                        }
                    }
                    Ok((_, count)) => {
                        // Not what the launcher protocol allows: it's this server's own supervisor's
                        // program, so stop listening to it rather than guess.
                        for handle in &handles[..count] {
                            let _ = sys::close(*handle);
                        }
                        return 1;
                    }
                    Err(e) if idle(e) => break,
                    Err(_) => break,
                }
            }
        }
        let asked = screenshot.and_then(|channel| sys::channel_read(channel, &mut bytes, &mut [], 0).ok().map(|(n, _)| (channel, n)));
        if let (Some((_, n)), Some(channel)) = (asked, launcher)
            && n > 4
            && bytes[..4] == *SCREENSHOT_OPEN
        {
            let mut request = LAUNCHER_OPEN.to_vec();
            request.extend_from_slice(&bytes[4..n]);
            let _ = sys::channel_write(channel, &request, &[]);
        }
        if let Some((_, 12)) = asked
            && bytes[..4] == *SCREENSHOT_CLICK
        {
            let x = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
            let y = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
            report_activity(activity, &mut activity_sent);
            for down in [true, false] {
                queue(&mut connections, server.input(Input::Pointer { x, y, down }));
            }
        }
        if let Some((channel, 4)) = asked
            && bytes[..4] == *SCREENSHOT
        {
            let (width, height) = server.dimensions();
            if let Ok(mut scene) = Canvas::new(width, height) {
                server.paint_reference(&mut scene);
                let pixels = scene.pixels();
                // SAFETY: a u32 slice read as the same memory's bytes.
                let raw = unsafe { core::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4) };
                if let Some(memory) = memory_with(raw) {
                    let mut answer = [0; 12];
                    answer[..4].copy_from_slice(SCREENSHOT);
                    answer[4..8].copy_from_slice(&width.to_le_bytes());
                    answer[8..].copy_from_slice(&height.to_le_bytes());
                    if sys::channel_write(channel, &answer, &[memory]).is_err() {
                        let _ = sys::close(memory);
                    }
                }
            }
        }
        if let Some(channel) = tray.filter(|_| !tray_gone) {
            let mut gone = false;
            while let Some(id) = server.take_tray_press() {
                let mut pressed = [0; 8];
                pressed[..4].copy_from_slice(TRAY_PRESSED);
                pressed[4..].copy_from_slice(&id.to_le_bytes());
                // A program that's behind misses a press rather than holding up the desktop.
                let _ = sys::channel_write(channel, &pressed, &[]);
            }
            for _ in 0..16 {
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Ok((n, count)) => match tray_request(&bytes[..n], count) {
                        Some(TrayRequest::Clear) => server.clear_tray(),
                        Some(TrayRequest::Icon(id, icon)) => {
                            let _ = server.set_tray_icon(id, icon);
                        }
                        Some(TrayRequest::Connect) => {
                            let id = next_connection;
                            if connect(&mut connections, &mut next_connection, notify, handles[0]) {
                                server.set_tray_client(id);
                            }
                        }
                        None => {
                            // Not what the tray sends. The channel stays: only a new run of the tray could replace it.
                            for handle in &handles[..count] {
                                let _ = sys::close(*handle);
                            }
                        }
                    },
                    Err(e) if idle(e) => break,
                    Err(_) => {
                        gone = true;
                        break;
                    }
                }
            }
            // Init holds the other end between the tray's runs, so a closed channel means it never will again: icons
            // nothing keeps up to date would mislead.
            if gone && !tray_gone {
                tray_gone = true;
                server.clear_tray();
                server.set_clock_pressable(false);
            }
        }
        for i in 0..connections.len() {
            if connections[i].dead {
                continue;
            }
            for _ in 0..8 {
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                let received =
                    sys::channel_read(connections[i].channel, &mut bytes, &mut handles, 0);
                // Only an offer brings a capability, the memory holding its text, and a new connection its channel.
                let offer = received.as_ref().ok().and_then(|(n, count)| {
                    let packet = Packet::decode(&bytes[..*n]);
                    let is_offer = matches!(
                        packet,
                        Ok(Packet {
                            message: Message::ClipboardOffer { .. }
                                | Message::Connect { .. }
                                | Message::ConnectChild { .. },
                            ..
                        })
                    );
                    if *count == usize::from(is_offer) {
                        None
                    } else {
                        for handle in &handles[..*count] {
                            let _ = sys::close(*handle);
                        }
                        Some(())
                    }
                });
                if offer.is_some() {
                    mark_dead(&mut connections[i], CloseReason::Attachments);
                    break;
                }
                match received.map(|(n, _)| n) {
                    Ok(n) => match Packet::decode(&bytes[..n]) {
                        Ok(p) => {
                            let id = connections[i].id;
                            let failed = |serial, window, e| {
                                vec![Delivery {
                                    client: id,
                                    packet: Packet::new(serial, window, Message::Error(e)),
                                }]
                            };
                            let surfaces = &mut connections[i].surfaces;
                            let out = match p.message {
                                Message::PresentShared { damage } => {
                                    crate::trace::present(id, p.serial);
                                    // The oldest, as a newer one waits for the client to take it.
                                    let result = surfaces
                                        .iter()
                                        .filter(|s| s.window == p.window)
                                        .min_by_key(|s| s.generation)
                                        .ok_or(Fault::Ownership)
                                        .and_then(|surface| {
                                            server.present_damage_from(
                                                id,
                                                p.window,
                                                p.serial,
                                                &damage,
                                                surface,
                                            )
                                        });
                                    match result {
                                        Ok(d) => {
                                            if !connections[i].first_presented {
                                                connections[i].first_presented = true;
                                                let title = server.window_title(p.window).unwrap_or("");
                                                dross_rt::println!("windowd: client {id} first window frame {title:?}");
                                            }
                                            vec![d]
                                        },
                                        Err(e) => failed(p.serial, p.window, e),
                                    }
                                }
                                Message::AddSurface => {
                                    // The next index of the window's newest generation, up to MAX_SURFACES; the
                                    // surface itself is made as the answer is queued (queue_with), before the next
                                    // message is read.
                                    let newest = surfaces.iter().filter(|s| s.window == p.window).map(|s| s.generation).max();
                                    let count = newest.map_or(0, |g| surfaces.iter().filter(|s| s.window == p.window && s.generation == g).count() as u32);
                                    match newest {
                                        Some(_) if count < MAX_SURFACES => vec![Delivery {
                                            client: id,
                                            packet: Packet::new(p.serial, p.window, Message::SurfaceAdded { index: count }),
                                        }],
                                        Some(_) => failed(p.serial, p.window, Fault::Geometry),
                                        None => failed(p.serial, p.window, Fault::Ownership),
                                    }
                                }
                                Message::PresentSurface { index, damage } => {
                                    crate::trace::present(id, p.serial);
                                    // As PresentShared, from that surface of the oldest generation; then, as the copy
                                    // is done, the surface is the client's again.
                                    let oldest = surfaces.iter().filter(|s| s.window == p.window).map(|s| s.generation).min();
                                    let result = surfaces
                                        .iter()
                                        .find(|s| s.window == p.window && Some(s.generation) == oldest && s.index == index)
                                        .ok_or(Fault::Ownership)
                                        .and_then(|surface| {
                                            server.present_damage_from(id, p.window, p.serial, &damage, surface)
                                        });
                                    match result {
                                        Ok(d) => vec![
                                            Delivery {
                                                client: id,
                                                packet: Packet::new(p.serial, p.window, Message::SurfaceReleased { index }),
                                            },
                                            d,
                                        ],
                                        Err(e) => failed(p.serial, p.window, e),
                                    }
                                }
                                Message::PresentConfigured { generation } => {
                                    let result = surfaces
                                        .iter()
                                        .find(|s| {
                                            s.window == p.window && s.generation == generation
                                        })
                                        .ok_or(Fault::Ownership)
                                        .and_then(|surface| {
                                            // Row by row into a 16-bit window's copy, so no whole 32-bit frame
                                            // is held to convert.
                                            server.present_configured_from(
                                                id,
                                                p.window,
                                                p.serial,
                                                generation,
                                                surface,
                                            )
                                        });
                                    match result {
                                        Ok(out) => {
                                            surfaces.retain(|s| {
                                                s.window != p.window || s.generation >= generation
                                            });
                                            out
                                        }
                                        Err(e) => failed(p.serial, p.window, e),
                                    }
                                }
                                Message::CreatePopup { .. } => {
                                    let (serial, parent) = (p.serial, p.window);
                                    let mut out = server.request(id, p);
                                    // A surface that can't be made refuses the popup, as its budget would.
                                    if let Some(placed) = out.iter().position(|d| {
                                        matches!(d.packet.message, Message::PopupPlaced { .. })
                                    }) {
                                        let popup = out[placed].packet.window;
                                        let Message::PopupPlaced { width, height, .. } = out[placed].packet.message else {
                                            unreachable!()
                                        };
                                        match Surface::new(popup, 0, 0, width, height) {
                                            Ok((surface, memory)) => {
                                                connections[i].surfaces.push(surface);
                                                let packet = out.remove(placed).packet;
                                                queue(&mut connections, core::mem::take(&mut out));
                                                if pending_room_with(&mut connections[i], &mut sys::channel_write, "popup") {
                                                    connections[i].pending.push_back(Pending { packet, memory: Some(memory) });
                                                } else {
                                                    let _ = sys::close(memory);
                                                }
                                            }
                                            Err(_) => {
                                                server.request(id, Packet::new(serial, popup, Message::Close));
                                                out[placed] = Delivery {
                                                    client: id,
                                                    packet: Packet::new(serial, parent, Message::Error(Fault::Limit)),
                                                };
                                            }
                                        }
                                    }
                                    out
                                }
                                Message::ClipboardOffer { len } => {
                                    // A refusal needs no answer: the old text stays.
                                    if let Some(text) = read_text(handles[0], len) {
                                        let _ = server.set_clipboard(id, p.window, text);
                                    }
                                    let _ = sys::close(handles[0]);
                                    Vec::new()
                                }
                                Message::Connect { over } => {
                                    // A refusal closes the channel, which the program sees as no window.
                                    let new = next_connection;
                                    if connect(
                                        &mut connections,
                                        &mut next_connection,
                                        notify,
                                        handles[0],
                                    ) && over
                                    {
                                        server.open_over(id, p.window, new);
                                    }
                                    Vec::new()
                                }
                                Message::ConnectChild { modal, over } => {
                                    // A refusal closes the channel, which the program sees as no window.
                                    let new = next_connection;
                                    if !server.owns(id, p.window) {
                                        let _ = sys::close(handles[0]);
                                    } else if connect(
                                        &mut connections,
                                        &mut next_connection,
                                        notify,
                                        handles[0],
                                    ) {
                                        server.open_child(id, p.window, new, modal, over);
                                    }
                                    Vec::new()
                                }
                                Message::ClipboardRequest => {
                                    if pending_room_with(
                                        &mut connections[i],
                                        &mut sys::channel_write,
                                        "clipboard-data",
                                    ) {
                                        let text = server.paste(id, p.window);
                                        let memory = memory_with(text);
                                        let len = if memory.is_some() {
                                            text.len() as u32
                                        } else {
                                            0
                                        };
                                        let packet = Packet::new(
                                            p.serial,
                                            p.window,
                                            Message::ClipboardData { len },
                                        );
                                        connections[i]
                                            .pending
                                            .push_back(Pending { packet, memory });
                                    }
                                    Vec::new()
                                }
                                _ => server.request(id, p),
                            };
                            let out = display.frames.hold(out);
                            queue(&mut connections, out);
                        }
                        Err(_) => {
                            mark_dead(&mut connections[i], CloseReason::Decode);
                            break;
                        }
                    },
                    Err(e) if idle(e) => break,
                    Err(error) => {
                        mark_dead(&mut connections[i], CloseReason::Read(error));
                        break;
                    }
                }
            }
            flush_with(&mut connections[i], &mut sys::channel_write);
        }
        for i in 0..connections.len() {
            if connections[i].dead && connections[i].channel.0 != 0 {
                if !matches!(
                    connections[i].fault,
                    Some(
                        CloseReason::Read(Error::PeerClosed) | CloseReason::Send(Error::PeerClosed)
                    )
                ) {
                    dross_rt::println!(
                        "windowd: client{} disconnect {:?}, pending{}",
                        connections[i].id,
                        connections[i].fault,
                        connections[i].pending.len()
                    );
                }
                let out = server.disconnect(connections[i].id);
                queue(&mut connections, out);
                let _ = sys::close(connections[i].channel);
                connections[i].channel = Handle(0);
                connections[i].pending.clear();
                connections[i].surfaces.clear();
            }
        }
        for connection in &mut connections {
            release_held(connection, &mut |channel| sys::channel_progress(channel).unwrap_or((0, 0)), &mut sys::channel_write);
        }
        // Connections come and go now, so finished ones don't stay on the list.
        connections.retain(|c| c.channel.0 != 0);
        server.poll_status(&mut status);
        for _ in 0..16 {
            let Some(channel) = settings else { break };
            let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
            match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                Ok((n, count)) => {
                    for handle in &handles[..count] {
                        let _ = sys::close(*handle);
                    }
                    let setting = if count == 0 { settings::parse(&bytes[..n]) } else { Err(Refused::Malformed) };
                    match (setting, &seat_thread) {
                        (Ok(setting), Some(thread)) => apply(setting, &mut server, &mut repeat, &mut thread.pointer.lock()),
                        (Ok(setting), None) => apply(setting, &mut server, &mut repeat, &mut pointer),
                        // A newer settingsd may know keys this doesn't. None of these values is private.
                        (Err(refused), _) if !setting_refused => {
                            setting_refused = true;
                            dross_rt::println!("windowd: setting ignored: {refused:?}");
                        }
                        (Err(_), _) => {}
                    }
                }
                Err(e) if idle(e) => break,
                Err(_) => settings = None,
            }
        }
        let first = server.is_dirty() && !presented;
        if let Some(channel) = activity.filter(|_| server.is_dirty() && drawing.frame(sys::clock())) {
            let _ = sys::channel_write(channel, b"drew", &[]);
        }
        if render(&mut server, &mut display).is_err() {
            dross_rt::println!("windowd: a frame failed; ending");
            return 1;
        }
        if first {
            presented = true;
            dross_rt::println!("windowd: first frame on the display at {} ms", sys::clock() / 1_000_000);
            if !launcher_ready && let Some(channel) = launcher {
                // The launcher handshake is a readiness signal: written only after the first successful
                // present and before this loop reads the launcher channel.
                send_launcher_capabilities(channel);
                launcher_ready = true;
            }
        }
        let done = core::mem::take(&mut display.frames.done);
        queue(&mut connections, done);
        // A deadline also retries backpressure: channel bindings signal readable,
        // not writable. Rendering adapters must bound any GPU waits.
        let wake = sys::after_ms(16).min(repeat.deadline().unwrap_or(u64::MAX)).min(server.power_deadline().unwrap_or(u64::MAX));
        match sys::notify_wait(notify, wake) {
            Ok(_) => {}
            Err(e) if idle(e) => {}
            Err(_) => return 1,
        }
    }
}

#[cfg(test)]
#[path = "windowd_pending_tests.rs"]
mod pending_tests;

#[path = "windowd_cost.rs"]
pub mod cost;
#[path = "windowd_accel.rs"]
pub mod accel;
#[path = "windowd_pixel_cost.rs"]
pub mod pixel_cost;

#[cfg(test)]
mod drawing_tests {
    use super::Drawing;
    const MS: u64 = 1_000_000;

    #[test]
    fn a_blinking_caret_or_a_lone_frame_is_not_sustained_drawing() {
        let mut drawing = Drawing::default();
        // Frames 530 ms apart (the caret), and one long after.
        assert!((1..20).all(|n| !drawing.frame(n * 530 * MS)));
        assert!(!drawing.frame(60_000 * MS));
    }

    #[test]
    fn an_animation_is_reported_at_most_every_250_ms() {
        let mut drawing = Drawing::default();
        let reported: alloc::vec::Vec<u64> = (0..61).map(|n| 1000 * MS + n * 16 * MS).filter(|&t| drawing.frame(t)).collect();
        // The first frame has nothing before it; the second reports; then every 250 ms of 16 ms frames.
        assert_eq!(reported.first(), Some(&(1016 * MS)));
        assert!(reported.windows(2).all(|w| w[1] - w[0] >= 250 * MS && w[1] - w[0] < 270 * MS));
        assert_eq!(reported.len(), 4);
        // After a pause, the animation's second frame reports again at once.
        assert!(!drawing.frame(5000 * MS));
        assert!(drawing.frame(5016 * MS));
    }
}

#[cfg(test)]
mod budget_tests {
    #[test]
    fn only_a_small_machine_has_fewer_window_pixels() {
        use super::total_pixels;
        use oscar_desktop::server::TOTAL_PIXELS;
        assert_eq!(total_pixels(16 << 30), TOTAL_PIXELS);
        assert_eq!(total_pixels(384 << 20), TOTAL_PIXELS);
        // The VAIO's 112 MB, of which the kernel reports 110 MiB: more than four windows the size of its 1024x480 panel.
        assert_eq!(total_pixels(110 << 20), 2_402_986);
        assert!(total_pixels(110 << 20) > 4 * 1024 * 480);
    }
}

#[cfg(test)]
mod seat_tests {
    #[test]
    fn integer_scale_maps_edges_and_keeps_keys() {
        use super::*;
        let pointer = Input::Pointer {
            x: 1079,
            y: 2339,
            down: true,
        };
        assert_eq!(
            scale_input(pointer, 3),
            Input::Pointer {
                x: 359,
                y: 779,
                down: true
            }
        );
        assert_eq!(
            scale_input(
                Input::Pointer {
                    x: -1,
                    y: -1,
                    down: false
                },
                3
            ),
            Input::Pointer {
                x: -1,
                y: -1,
                down: false
            }
        );
        let key = Input::press(oscar_desktop::protocol::Key::Enter, Default::default());
        assert_eq!(scale_input(key, 3), key);
    }

    #[test]
    fn scaled_damage_respects_stride_clip_and_color() {
        use super::*;
        let mut canvas = Canvas::new(2, 2).unwrap();
        canvas
            .pixels_mut()
            .copy_from_slice(&[0x112233, 0x445566, 0x778899, 0xaabbcc]);
        let mut pixels = vec![0xdeadbeef; 8 * 6];
        let mut display = Display {
            notify: Handle(0),
            frames: HeldFrames::default(),
            present: None,
            scanout: None,
            offset: 0,
            bytes: (pixels.len() * 4) as u64,
            at: pixels.as_mut_ptr(),
            stride: 8,
            format: bootinfo::PixelFormat::Rgb,
            pixel: Format::Xrgb8888,
            width: 6,
            height: 6,
            scale: 3,
        };
        display.present_damage(&canvas, &[Rect::new(1, 1, 99, 99)]);
        for y in 0..6 {
            for x in 0..8 {
                assert_eq!(
                    pixels[y * 8 + x],
                    if y >= 3 && (3..6).contains(&x) {
                        0xccbbaa
                    } else {
                        0xdeadbeef
                    }
                );
            }
        }
    }

    #[test]
    fn ten_bit_scanout_preserves_channel_order_and_stride_padding() {
        let mut pixels = [0xdead_beef; 4];
        let mut display = Display {
            notify: Handle(0), frames: HeldFrames::default(), present: None, scanout: None,
            offset: 0, bytes: 16, at: pixels.as_mut_ptr(), stride: 4,
            format: bootinfo::PixelFormat::Bgr10, pixel: Format::Xrgb8888, width: 3, height: 1, scale: 1,
        };
        display.present_pixels(&[0xff0000, 0x00ff00, 0x0000ff], 3);
        assert_eq!(pixels, [0x3ff00000, 0x000ffc00, 0x000003ff, 0xdead_beef]);
    }

    /// A display of 16-bit pixels, `width` by `height` with a stride of `width + 2`, over `pixels`.
    fn narrow(pixels: &mut [u16], width: u32, height: u32, scale: u32) -> Display {
        Display {
            notify: Handle(0), frames: HeldFrames::default(), present: None, scanout: None,
            offset: 0, bytes: pixels.len() as u64 * 2, at: pixels.as_mut_ptr() as *mut u32,
            stride: width as usize + 2, format: bootinfo::PixelFormat::Bgr, pixel: Format::Rgb565, width, height, scale,
        }
    }

    #[test]
    fn a_16_bit_display_shows_either_canvas_dithered_at_its_place() {
        use oscar_desktop::pixels::rgb565;
        let (width, height) = (37, 5);
        let colors = |x: usize, y: usize| (x as u32 * 0x070503 + y as u32 * 0x302010) & 0xffffff;
        for format in [Format::Xrgb8888, Format::Rgb565] {
            let mut canvas = Canvas::new_in(format, width, height).unwrap();
            for y in 0..height as usize {
                for x in 0..width as usize {
                    canvas.fill(Rect::new(x as i32, y as i32, 1, 1), colors(x, y));
                }
            }
            let mut pixels = vec![0xdeadu16; (width as usize + 2) * height as usize];
            let mut display = narrow(&mut pixels, width, height, 1);
            display.present_damage(&canvas, &[Rect::new(3, 1, 30, 3)]);
            for y in 0..height as usize {
                for x in 0..width as usize + 2 {
                    let inside = (3..33).contains(&x) && (1..4).contains(&y);
                    // A 16-bit canvas dithered when it was drawn, at the same places.
                    let want = if inside { rgb565(colors(x, y), x, y) } else { 0xdead };
                    assert_eq!(pixels[y * (width as usize + 2) + x], want, "{format:?} {x},{y}");
                }
            }
            // Scaled by 2: a 16-bit canvas's pixels repeat; a 32-bit one's dither at the display's places.
            let mut pixels = vec![0xdeadu16; (2 * width as usize + 2) * 2 * height as usize];
            let mut display = narrow(&mut pixels, 2 * width, 2 * height, 2);
            display.present(&canvas);
            for y in 0..2 * height as usize {
                for x in 0..2 * width as usize {
                    let color = colors(x / 2, y / 2);
                    let want = match format {
                        Format::Rgb565 => rgb565(color, x / 2, y / 2),
                        Format::Xrgb8888 => rgb565(color, x, y),
                    };
                    let got = pixels[y * (2 * width as usize + 2) + x];
                    assert_eq!(got, want, "{format:?} scaled {x},{y}");
                }
            }
        }
    }

    use super::*;
    #[test]
    fn tray_messages_are_exact_or_refused() {
        let mut icon = TRAY_ICON.to_vec();
        icon.extend_from_slice(&7u32.to_le_bytes());
        assert!(matches!(tray_request(&icon, 0), Some(TrayRequest::Icon(7, None))));
        icon.extend((0..256u32).flat_map(|i| (0xff00_0000 | i).to_le_bytes()));
        let Some(TrayRequest::Icon(7, Some(image))) = tray_request(&icon, 0) else { panic!("an icon") };
        assert_eq!((image.width(), image.height()), (16, 16));
        assert_eq!(image.pixels()[255], 255, "only the color is kept");
        assert!(tray_request(&icon[..icon.len() - 1], 0).is_none());
        assert!(tray_request(&icon, 1).is_none());
        assert!(matches!(tray_request(TRAY_CONNECT, 1), Some(TrayRequest::Connect)));
        assert!(tray_request(TRAY_CONNECT, 0).is_none());
        assert!(tray_request(b"", 0).is_none());
        assert!(tray_request(TRAY_PRESSED, 0).is_none());
        assert!(matches!(tray_request(TRAY_CLEAR, 0), Some(TrayRequest::Clear)));
        assert!(tray_request(TRAY_CLEAR, 1).is_none());
    }
    #[test]
    fn frame_done_waits_for_the_scene_on_a_render_thread_only() {
        let answer = |serial, message| Delivery { client: 1, packet: Packet::new(serial, 1, message) };
        let mut direct = HeldFrames::default();
        assert_eq!(direct.hold(vec![answer(1, Message::FrameDone)]).len(), 1);
        let mut frames = HeldFrames { paced: true, ..HeldFrames::default() };
        let rest = frames.hold(vec![answer(1, Message::FrameDone), answer(2, Message::Close)]);
        assert_eq!(rest.len(), 1);
        assert!(frames.done.is_empty());
        frames.scene_taken();
        assert_eq!(core::mem::take(&mut frames.done)[0].packet.serial, 1);
        // Read while that scene renders, so it waits for the next one.
        assert!(frames.hold(vec![answer(3, Message::FrameDone)]).is_empty());
        assert!(frames.done.is_empty());
        frames.scene_taken();
        assert_eq!(frames.done[0].packet.serial, 3);
    }

    fn pointer(x: i32, y: i32, down: bool) -> Input {
        Input::Pointer { x, y, down }
    }
    fn batch(seat: &mut SeatInput, inputs: &[Input]) -> Vec<Input> {
        let mut delivered = Vec::new();
        for &input in inputs {
            seat.push(input, |input| delivered.push(input));
        }
        seat.flush(|input| delivered.push(input));
        delivered
    }

    #[test]
    fn queued_drag_preserves_press_position_and_close_target() {
        let mut server = Server::new(1280, 800).unwrap();
        server.request(1, Packet::new(1, 0, Message::CreateShared {
            width: 640, height: 400, title: "Doom".into(),
        }));
        let (x, y, width, _) = server.window_rect(1).unwrap();
        let mut seat = SeatInput::default();
        let drag = batch(&mut seat, &[
            pointer(x + 32, y + 8, true),
            pointer(x + 52, y + 28, true),
            pointer(x + 72, y + 48, true),
            pointer(x + 72, y + 48, false),
        ]);
        assert_eq!(drag.len(), 3, "only intermediate motion is redundant");
        for input in drag { server.input(input); }
        let moved = server.window_rect(1).unwrap();
        assert_eq!((moved.0, moved.1), (x + 40, y + 40));
        let mut requests = Vec::new();
        for input in batch(&mut seat, &[
            pointer(moved.0 + width as i32 - 13, moved.1 + 10, true),
            pointer(moved.0 + width as i32 - 13, moved.1 + 10, false),
        ]) {
            requests.extend(server.input(input));
        }
        assert_eq!(requests.iter().filter(|delivery|
            matches!(delivery.packet.message, Message::CloseRequested)).count(), 1);
    }

    #[test]
    fn a_surface_is_only_read_inside_its_mapping() {
        let client: Vec<u32> = (0..8).collect();
        let surface = core::mem::ManuallyDrop::new(Surface {
            window: 1,
            generation: 0,
            index: 0,
            width: 8,
            height: 1,
            memory: Handle(0),
            at: client.as_ptr() as u64,
            size: 32,
        });
        let mut pixels = [99; 4];
        surface.read(2, &mut pixels);
        assert_eq!(pixels, [2, 3, 4, 5]);
        let mut pixels = [99; 4];
        surface.read(6, &mut pixels);
        assert_eq!(pixels, [6, 7, 99, 99], "what's past the end stays as it was");
        let mut pixels = [99; 2];
        let mut rgb = [99u16; 4];
        (&*surface).read16(6, &mut rgb, 1, 2);
        assert_eq!(rgb, [pixels::rgb565(6, 1, 2), pixels::rgb565(7, 2, 2), 99, 99]);
        (&*surface).read16(usize::MAX, &mut rgb, 1, 2);
        surface.read(8, &mut pixels);
        assert_eq!(pixels, [99, 99]);
    }

    #[test]
    fn button_state_and_order_survive_batch_boundaries() {
        let mut seat = SeatInput::default();
        let press = pointer(110, 50, true);
        assert_eq!(batch(&mut seat, &[press]), vec![press]);
        let motion = pointer(150, 90, true);
        let key = Input::KeyboardState { modifiers: 0, keys: [4, 0, 0, 0, 0, 0] };
        let release = pointer(150, 90, false);
        assert_eq!(batch(&mut seat, &[pointer(130, 70, true), motion, key, release]),
            vec![motion, key, release]);
    }
}
