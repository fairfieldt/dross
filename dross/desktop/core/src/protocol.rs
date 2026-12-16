//! Versioned little-endian messages; never cast untrusted bytes to Rust structs.
use crate::canvas::Rect;
use alloc::{string::String, vec::Vec};

/// Change this with any change to the messages. Programs and the window server must have the same one, and shipped
/// programs are kept by it, so that a window server only finds those made for it.
pub const VERSION: u16 = 3;
pub const MAX_PACKET: usize = 60 * 1024;
pub const HEADER: usize = 20;
/// 80 bytes would be only about 26 CJK characters.
pub const MAX_TITLE: usize = 256;
/// The biggest title mask: it's blitted into a tab of at most half the screen, in a title bar this tall.
pub const MAX_TITLE_MASK_WIDTH: u32 = 2048;
pub const MAX_TITLE_MASK_HEIGHT: u32 = 19;
pub const MAX_DIMENSION: u32 = 4096;
pub const MAX_TEXT: usize = 4096;
/// The most text a program can copy.
pub const MAX_CLIPBOARD: usize = 1024 * 1024;
/// The most pieces a composition can have.
pub const MAX_PREEDIT_SEGMENTS: usize = 32;
/// The most rectangles a present can name: as many as the toolkit and the window server each keep before they merge
/// them. A client with more merges them or names none, and more than this on the wire is `Fault::Malformed`.
pub const MAX_PRESENT_DAMAGE: usize = 8;
/// Surfaces a shared window may have, its first included (`AddSurface`).
pub const MAX_SURFACES: u32 = 3;
/// A rectangle of a present on the wire: x and y as `i32`, then width and height as `u32`.
const PRESENT_RECT: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Fault {
    Malformed = 1,
    Version = 2,
    Ownership = 3,
    Limit = 4,
    Geometry = 5,
    Unknown = 6,
}

/// `Understands` bit: the client reads `Adjusted`.
pub const UNDERSTANDS_ADJUSTED: u32 = 1;
/// `Understands` bit: the client reads `Input::SecondaryRelease`, so it can tell a held button from a click. A server
/// that sends it says so (launcher value `window-pointer`): from another, a press is all there is.
pub const UNDERSTANDS_SECONDARY: u32 = 2;

/// `Input::SecondaryPress`'s `x` from a seat whose writer also says when the button is let go. Zero, from a driver from
/// before this, is a click: nothing more comes of it.
pub const SECONDARY_HELD: i32 = 1;

/// What the server changed in a client's request to fit the screen (`Message::Adjusted`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adjustment {
    /// The window's size, from `Create` or `CreateShared`: it's the one in the reply.
    Size = 1,
    /// The smallest size the user may make the window, from `SetResizable`.
    Minimum = 2,
}

/// What a client can ask the pointer to look like over its window. The server draws it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    /// Over text.
    IBeam,
    /// Over a link.
    Hand,
    /// Over something that drags left and right.
    ResizeHorizontal,
    /// Over something that drags up and down.
    ResizeVertical,
    /// None, for a program that draws its own. Only the window's content goes without: its frame has the arrow. Sent
    /// only to a server that has said it takes it (launcher value `window-pointer`): an older one ends the client.
    Hidden,
}

/// What a key means on the user's layout. `Input::Key`'s `usage` says which key it physically is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// What this key is at this modifier level. What it types comes separately, as `Message::Text`.
    Character(char),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Tab,
    Escape,
    PageUp,
    PageDown,
    Insert,
    /// F1 to F24.
    Function(u8),
    PrintScreen,
    ScrollLock,
    Pause,
    /// The context menu key.
    Menu,
    /// The mouse's back button, with no physical key behind it.
    Back,
    /// The mouse's forward button.
    Forward,
    /// The phone's volume keys, as the keyboard page's Volume Up and Down usages (`0x80`, `0x81`).
    VolumeUp,
    VolumeDown,
    /// The power key (keyboard page usage `0x66`). The shell decides what it does; nothing here switches anything off.
    Power,
    CapsLock,
    NumLock,
    Shift,
    Control,
    Alt,
    Super,
    /// Types nothing now, and changes what the next key types.
    Dead,
    /// The layout has nothing for this key at this level.
    Unidentified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    Press,
    /// Still held, as the seat's timer says.
    Repeat,
    Release,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods(pub u8);
impl Mods {
    pub const SHIFT: u8 = 1;
    pub const CTRL: u8 = 2;
    pub const ALT: u8 = 4;
    /// The Command or Windows key.
    pub const SUPER: u8 = 8;
    /// Caps Lock is on.
    pub const CAPS: u8 = 16;
    pub fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }
    /// The modifier application shortcuts use. Super is the primary one; Ctrl works too, as PC
    /// keyboards teach, except in a terminal, which passes Ctrl through to the shell.
    pub fn shortcut(self) -> bool {
        self.has(Self::SUPER) || self.has(Self::CTRL)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchPoint {
    pub id: u32,
    pub x: i32,
    pub y: i32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// Complete contact frame from one device. Cancel invalidates all its contacts without activating keys.
    TouchFrame {
        device: u32,
        time: u64,
        count: u8,
        contacts: [TouchPoint; 16],
        cancel: bool,
    },
    Touch {
        device: u32,
        id: u32,
        x: i32,
        y: i32,
        phase: TouchPhase,
        time: u64,
    },
    Pointer {
        x: i32,
        y: i32,
        down: bool,
    },
    /// A key moved. `usage` is its USB HID keyboard usage, the same whatever the layout, or 0 if there's no physical
    /// key behind it. A window can hear a release with no press before it, if focus came to it in between, so a release
    /// is matched by `usage`, since `logical` follows the modifiers at the time.
    Key {
        usage: u8,
        logical: Key,
        state: KeyState,
        mods: Mods,
    },
    /// From a seat only: a key moved, as a USB HID keyboard usage, with the modifier keys as a report's first byte has
    /// them. The window server's layout turns this into `Key` and `Message::Text`.
    SeatKey {
        usage: u8,
        state: KeyState,
        modifiers: u8,
    },
    /// The wheel turned, `delta` notches away from the user if positive. From the seat, `x` and `y`
    /// are zero; a window hears where the pointer is on it.
    Wheel {
        x: i32,
        y: i32,
        delta: i32,
    },
    /// The mouse's other button was pressed, usually to ask for a context menu. From the seat, `x`
    /// is zero or `SECONDARY_HELD` and `y` is zero; a window hears where the pointer is on it.
    SecondaryPress {
        x: i32,
        y: i32,
    },
    /// The button was let go: to the window its press went to, wherever the pointer is now, and only if the client
    /// `UNDERSTANDS_SECONDARY`. Until then that window hears the pointer's moves. A seat says it with the release of a
    /// `Key::Menu` that has no physical key (`seat::SeatPointer`), which a server from before this can read.
    SecondaryRelease {
        x: i32,
        y: i32,
    },
    /// USB HID keyboard usage, independent of text layout and key repeat.
    KeyboardState {
        modifiers: u8,
        keys: [u8; 6],
    },
    /// Buttons: A B X Y L1 R1 Select Start Steam QAM L3 R3 Up Right Down Left
    /// L4 L5 R4 R5 left-pad right-pad L2 R2. Axes: LX LY RX RY LT RT;
    /// stick range -32767..32767 (down positive), triggers 0..32767.
    Gamepad { buttons: u32, axes: [i16; 6] },
}
impl Input {
    /// A press of this key with no physical key behind it, for tests and for programs passing a key on.
    pub fn press(logical: Key, mods: Mods) -> Self {
        Self::Key {
            usage: 0,
            logical,
            state: KeyState::Press,
            mods,
        }
    }
}

/// What a text control holds, as a hint to the input method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContentType {
    #[default]
    Text,
    /// A password: not composed, and nothing about it is kept.
    Password,
    /// Digits and the like: not composed.
    Number,
}

/// What the focused control of a window wants from the keyboard. Turning it off ends any composition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextState {
    /// A control that takes typed text has focus.
    pub enabled: bool,
    pub content_type: ContentType,
    /// Where the caret is on the window, in pixels, for an input method to place itself by. It can be off the window.
    pub caret_rect: Rect,
}

/// A piece of a composition, drawn apart from the pieces beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreeditSegment {
    /// In bytes.
    pub len: u32,
    /// The piece being worked on, which stands out.
    pub emphasis: bool,
}

/// Text the user is still composing, shown at the caret and not yet part of what's edited.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preedit {
    /// Empty when the composition was cancelled.
    pub utf8: String,
    /// A byte offset in `utf8`. `None` hides the caret.
    pub cursor: Option<u32>,
    /// All of `utf8`, in order.
    pub segments: Vec<PreeditSegment>,
}
impl Preedit {
    fn valid(&self) -> bool {
        if !valid_text(&self.utf8) {
            return false;
        }
        if self.utf8.is_empty() {
            return self.cursor.is_none() && self.segments.is_empty();
        }
        if self.segments.is_empty() || self.segments.len() > MAX_PREEDIT_SEGMENTS {
            return false;
        }
        let mut at = 0usize;
        for segment in &self.segments {
            at = at.saturating_add(segment.len as usize);
            if segment.len == 0 || !self.utf8.is_char_boundary(at) {
                return false;
            }
        }
        at == self.utf8.len() && self.cursor.is_none_or(|cursor| self.utf8.is_char_boundary(cursor as usize))
    }
}

/// Text from the keyboard has no line breaks or other controls in it: Enter and Tab are keys.
fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.chars().any(char::is_control)
}

const NO_CURSOR: u32 = u32::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Create {
        width: u32,
        height: u32,
        title: String,
    },
    /// Optional shared-surface extension; the server allocates the buffer.
    CreateShared {
        width: u32,
        height: u32,
        title: String,
    },
    /// Exactly one mapped-memory capability accompanies this server reply.
    CreatedShared {
        width: u32,
        height: u32,
    },
    /// The client promises not to write again until the matching FrameDone. `damage` is where this frame differs from
    /// its last, in pixels from the top left of the window, at most `MAX_PRESENT_DAMAGE` rectangles. Any numbers will do:
    /// the server clips them to the window. Empty means all of it, for a program that doesn't keep track.
    PresentShared {
        damage: Vec<Rect>,
    },
    Created {
        width: u32,
        height: u32,
    },
    /// Pixel offset in a tightly packed opaque XRGB8888 client surface.
    Upload {
        offset: u32,
        pixels: Vec<u32>,
    },
    Present,
    FrameDone,
    Close,
    Closed,
    CloseRequested,
    /// Replaces the title bar's text.
    SetTitle(String),
    /// The user may resize this shared window, down to this size.
    SetResizable {
        min_width: u32,
        min_height: u32,
    },
    /// The user asked for this size. Exactly one mapped-memory capability, the surface for that
    /// size, accompanies it. The window keeps its size until `PresentConfigured`.
    Configure {
        generation: u32,
        width: u32,
        height: u32,
    },
    /// `PresentShared` for a frame on the surface of this `Configure`, which also takes the size. It's always all of the
    /// window: the surface is new, so nothing of the last frame is in it.
    PresentConfigured {
        generation: u32,
    },
    /// Asks for another surface the size of the window's, so the client can draw into one while the server holds
    /// another, as a swapchain does. The server answers `SurfaceAdded`, or `Error` past `MAX_SURFACES` per window.
    AddSurface,
    /// Exactly one mapped-memory capability, a surface like the window's, accompanies it. The window's first surface
    /// (from `CreatedShared` or `Configure`) is index 0. A `Configure` ends every surface but its own; add them again.
    SurfaceAdded {
        index: u32,
    },
    /// `PresentShared` for the surface numbered `index`. The client doesn't write it again until `SurfaceReleased`;
    /// `FrameDone` still follows the frame that shows it, for pacing, but the next frame may go into a released surface.
    PresentSurface {
        index: u32,
        damage: Vec<Rect>,
    },
    /// Window 0, before `CreateShared`: what of the newer replies this client reads (`UNDERSTANDS_*` bits; the server
    /// ignores the rest). Sent only to a server that has said it takes it (launcher value `window-adjusted`): an older
    /// server ends a client that sends a message it doesn't know.
    Understands {
        features: u32,
    },
    /// The server changed what the client asked for, rather than refusing it: a window larger than the screen allows
    /// (or smaller than a window may be) is made to fit, and a minimum larger than the window becomes the window's
    /// size. After `Created`/`CreatedShared`, or in answer to `SetResizable`, and only to a client that `Understands`
    /// it; another learns its size from the reply alone.
    Adjusted {
        what: Adjustment,
        width: u32,
        height: u32,
    },
    /// The server reads that surface no longer: the client may draw into it. Only a surface presented with
    /// `PresentSurface` is released this way, and the window's current content never is.
    SurfaceReleased {
        index: u32,
    },
    /// This is what the user copied: `len` bytes of UTF-8 in the one memory capability with it.
    ClipboardOffer {
        len: u32,
    },
    /// The user asked to paste. Only the focused window, after input from the user, gets the text.
    ClipboardRequest,
    /// Exactly one channel endpoint accompanies this: a new connection, for another window of the program, which opens
    /// over this window if `over`.
    Connect { over: bool },
    /// Exactly one channel endpoint accompanies this: a new connection, whose windows are children of this window. They
    /// stay above it, rise with it and close with it, and while a `modal` one is open this window takes no input. They
    /// open centered over it if `over`, else wherever there's room. One too large for the screen is made smaller.
    ConnectChild { modal: bool, over: bool },
    /// The answer: `len` bytes of UTF-8 in the one memory capability with it. Zero, with none, if
    /// there's nothing to paste or the window may not have it.
    ClipboardData {
        len: u32,
    },
    Focus(bool),
    Input(Input),
    /// From a seat only: a mouse or trackpad moved this far, in its own counts, with its button as `down` says. The
    /// window server keeps the pointer's place, scales the motion by the pointer speed and keeps it on the screen.
    /// Absolute devices, such as a tablet, send `Input::Pointer` instead.
    SeatMotion { dx: i32, dy: i32, down: bool },
    /// From a seat only: a wheel turned `delta` notches, as `Input::Wheel` has them. `trackpad` says it was two fingers
    /// on a trackpad rather than a mouse's wheel. The window server sets the direction.
    SeatWheel { delta: i32, trackpad: bool },
    /// From a seat only, first on each run of a writer: the packet's `window` is the writer, its `serial` the run.
    /// Whatever the writer's earlier runs held (keys, buttons, touches) is released. Every other seat packet carries
    /// the same writer and run, or zeros from a writer that doesn't say.
    SeatReset,
    /// The user typed this, in the focused control, replacing any composition. One key can make several scalars.
    Text(String),
    /// The composition is now this.
    Preedit(Preedit),
    /// From the client: what the focused control wants from the keyboard.
    TextState(TextState),
    Error(Fault),
    /// A popup of this size over the window named in the header, against this rectangle of its content, for a window
    /// with focus that's had input from the user since it last asked. The answer is `PopupPlaced` or `Error`, with this
    /// serial. The popup never has focus, and `Closed` on it says it's gone.
    CreatePopup {
        anchor_x: i32,
        anchor_y: i32,
        anchor_width: u32,
        anchor_height: u32,
        width: u32,
        height: u32,
    },
    /// Where the popup went, relative to its parent's content, and how big it is, then where a popup can go, for one
    /// that grows sideways. The header names the popup. Exactly one mapped-memory capability accompanies this, its surface.
    PopupPlaced {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        room_x: i32,
        room_y: i32,
        room_width: u32,
        room_height: u32,
    },
    /// What the pointer looks like over this window's content.
    SetCursor(Cursor),
    /// Replaces the title with this text and a mask of it, `width * height` bytes of coverage from the top row down,
    /// which the title bar blits instead of drawing the text.
    SetTitleMask {
        title: String,
        width: u32,
        height: u32,
        mask: Vec<u8>,
    },
    /// Mirrors the title tab and the close box, for a right-to-left language.
    SetDirection {
        rtl: bool,
    },
    EditorState(Option<crate::input::TextState>),
    InputContext {
        session: u64,
        state: Option<crate::input::TextState>,
    },
    TextEdit(crate::input::TextEdit),
    TextReply(crate::input::TextReply),
    PanelVisible(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub serial: u32,
    pub window: u32,
    pub message: Message,
}

fn put(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_le_bytes());
}
fn get(bytes: &[u8], at: usize) -> Result<u32, Fault> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + 4)
            .ok_or(Fault::Malformed)?
            .try_into()
            .map_err(|_| Fault::Malformed)?,
    ))
}
fn boolean(n: u8) -> Result<bool, Fault> {
    match n {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Fault::Malformed),
    }
}

fn cursor_code(cursor: Cursor) -> u8 {
    match cursor {
        Cursor::Arrow => 0,
        Cursor::IBeam => 1,
        Cursor::Hand => 2,
        Cursor::ResizeHorizontal => 3,
        Cursor::ResizeVertical => 4,
        Cursor::Hidden => 5,
    }
}
fn title_valid(title: &str) -> bool {
    title.len() <= MAX_TITLE && !title.chars().any(char::is_control)
}
fn popup_size_valid(width: u32, height: u32) -> bool {
    (1..=MAX_DIMENSION).contains(&width) && (1..=MAX_DIMENSION).contains(&height)
}
pub(crate) fn title_mask_valid(width: u32, height: u32, len: usize) -> bool {
    (1..=MAX_TITLE_MASK_WIDTH).contains(&width)
        && (1..=MAX_TITLE_MASK_HEIGHT).contains(&height)
        && len == width as usize * height as usize
}

impl Packet {
    pub fn new(serial: u32, window: u32, message: Message) -> Self {
        Self {
            serial,
            window,
            message,
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>, Fault> {
        let mut p = Vec::new();
        let op: u16 = match &self.message {
            Message::Create {
                width,
                height,
                title,
            }
            | Message::CreateShared {
                width,
                height,
                title,
            } => {
                if !title_valid(title) {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *width);
                put(&mut p, *height);
                p.extend_from_slice(title.as_bytes());
                if matches!(self.message, Message::CreateShared { .. }) {
                    13
                } else {
                    1
                }
            }
            Message::CreatedShared { width, height } => {
                put(&mut p, *width);
                put(&mut p, *height);
                14
            }
            Message::PresentShared { damage } => {
                if damage.len() > MAX_PRESENT_DAMAGE {
                    return Err(Fault::Malformed);
                }
                for rect in damage {
                    put(&mut p, rect.x as u32);
                    put(&mut p, rect.y as u32);
                    put(&mut p, rect.w);
                    put(&mut p, rect.h);
                }
                15
            }
            Message::SetTitle(title) => {
                if !title_valid(title) {
                    return Err(Fault::Malformed);
                }
                p.extend_from_slice(title.as_bytes());
                17
            }
            Message::CreatePopup {
                anchor_x,
                anchor_y,
                anchor_width,
                anchor_height,
                width,
                height,
            } => {
                if !popup_size_valid(*width, *height)
                    || *anchor_width > MAX_DIMENSION
                    || *anchor_height > MAX_DIMENSION
                {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *anchor_x as u32);
                put(&mut p, *anchor_y as u32);
                put(&mut p, *anchor_width);
                put(&mut p, *anchor_height);
                put(&mut p, *width);
                put(&mut p, *height);
                35
            }
            Message::PopupPlaced {
                x,
                y,
                width,
                height,
                room_x,
                room_y,
                room_width,
                room_height,
            } => {
                if !popup_size_valid(*width, *height)
                    || *room_width > MAX_DIMENSION
                    || *room_height > MAX_DIMENSION
                {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *x as u32);
                put(&mut p, *y as u32);
                put(&mut p, *width);
                put(&mut p, *height);
                put(&mut p, *room_x as u32);
                put(&mut p, *room_y as u32);
                put(&mut p, *room_width);
                put(&mut p, *room_height);
                36
            }
            Message::SetCursor(cursor) => {
                p.push(cursor_code(*cursor));
                37
            }
            Message::SetTitleMask {
                title,
                width,
                height,
                mask,
            } => {
                if !title_valid(title) || !title_mask_valid(*width, *height, mask.len()) {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *width);
                put(&mut p, *height);
                put(&mut p, title.len() as u32);
                p.extend_from_slice(title.as_bytes());
                p.extend_from_slice(mask);
                38
            }
            Message::SetDirection { rtl } => {
                p.push(u8::from(*rtl));
                39
            }
            Message::SetResizable {
                min_width,
                min_height,
            } => {
                put(&mut p, *min_width);
                put(&mut p, *min_height);
                18
            }
            Message::Configure {
                generation,
                width,
                height,
            } => {
                put(&mut p, *generation);
                put(&mut p, *width);
                put(&mut p, *height);
                19
            }
            Message::PresentConfigured { generation } => {
                put(&mut p, *generation);
                20
            }
            Message::AddSurface => 44,
            Message::SurfaceAdded { index } => {
                put(&mut p, *index);
                45
            }
            Message::PresentSurface { index, damage } => {
                if damage.len() > MAX_PRESENT_DAMAGE || *index >= MAX_SURFACES {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *index);
                for rect in damage {
                    put(&mut p, rect.x as u32);
                    put(&mut p, rect.y as u32);
                    put(&mut p, rect.w);
                    put(&mut p, rect.h);
                }
                46
            }
            Message::SurfaceReleased { index } => {
                put(&mut p, *index);
                47
            }
            Message::Understands { features } => {
                put(&mut p, *features);
                49
            }
            Message::Adjusted { what, width, height } => {
                put(&mut p, *what as u32);
                put(&mut p, *width);
                put(&mut p, *height);
                48
            }
            Message::Input(Input::Wheel { x, y, delta }) => {
                put(&mut p, *x as u32);
                put(&mut p, *y as u32);
                put(&mut p, *delta as u32);
                21
            }
            Message::Input(Input::SecondaryPress { x, y }) => {
                put(&mut p, *x as u32);
                put(&mut p, *y as u32);
                25
            }
            Message::Input(Input::SecondaryRelease { x, y }) => {
                put(&mut p, *x as u32);
                put(&mut p, *y as u32);
                53
            }
            Message::ClipboardOffer { len } => {
                put(&mut p, *len);
                22
            }
            Message::ClipboardRequest => 23,
            Message::Connect { over } => {
                p.push(u8::from(*over));
                26
            }
            Message::ConnectChild { modal, over } => {
                p.push(u8::from(*modal));
                p.push(u8::from(*over));
                30
            }
            Message::ClipboardData { len } => {
                put(&mut p, *len);
                24
            }
            Message::Input(Input::Gamepad { buttons, axes }) => {
                if buttons & !0x00ff_ffff != 0 || axes[4..].iter().any(|v| *v < 0) {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *buttons);
                for axis in axes { p.extend_from_slice(&axis.to_le_bytes()); }
                25
            }
            Message::Created { width, height } => {
                put(&mut p, *width);
                put(&mut p, *height);
                2
            }
            Message::Upload { offset, pixels } => {
                put(&mut p, *offset);
                for v in pixels {
                    put(&mut p, *v);
                }
                3
            }
            Message::Present => 4,
            Message::FrameDone => 5,
            Message::Close => 6,
            Message::Closed => 7,
            Message::CloseRequested => 8,
            Message::Focus(f) => {
                p.push(u8::from(*f));
                9
            }
            Message::Input(Input::Pointer { x, y, down }) => {
                put(&mut p, *x as u32);
                put(&mut p, *y as u32);
                p.push(u8::from(*down));
                10
            }
            Message::Input(Input::Key {
                usage,
                logical,
                state,
                mods,
            }) => {
                if !valid_usage(*usage) || mods.0 & !MODS != 0 {
                    return Err(Fault::Malformed);
                }
                put(&mut p, key_code(*logical));
                p.push(*usage);
                p.push(*state as u8);
                p.push(mods.0);
                11
            }
            Message::Input(Input::SeatKey {
                usage,
                state,
                modifiers,
            }) => {
                if !valid_usage(*usage) || *usage == 0 {
                    return Err(Fault::Malformed);
                }
                p.push(*usage);
                p.push(*state as u8);
                p.push(*modifiers);
                40
            }
            Message::Text(text) => {
                if text.is_empty() || !valid_text(text) {
                    return Err(Fault::Malformed);
                }
                p.extend_from_slice(text.as_bytes());
                41
            }
            Message::Preedit(preedit) => {
                if !preedit.valid() {
                    return Err(Fault::Malformed);
                }
                put(&mut p, preedit.cursor.unwrap_or(NO_CURSOR));
                p.push(preedit.segments.len() as u8);
                for segment in &preedit.segments {
                    put(&mut p, segment.len);
                    p.push(u8::from(segment.emphasis));
                }
                p.extend_from_slice(preedit.utf8.as_bytes());
                42
            }
            Message::TextState(state) => {
                let rect = state.caret_rect;
                if rect.w > MAX_DIMENSION || rect.h > MAX_DIMENSION {
                    return Err(Fault::Malformed);
                }
                p.push(u8::from(state.enabled));
                p.push(state.content_type as u8);
                put(&mut p, rect.x as u32);
                put(&mut p, rect.y as u32);
                put(&mut p, rect.w);
                put(&mut p, rect.h);
                43
            }
            Message::SeatMotion { dx, dy, down } => {
                put(&mut p, *dx as u32);
                put(&mut p, *dy as u32);
                p.push(u8::from(*down));
                50
            }
            Message::SeatWheel { delta, trackpad } => {
                put(&mut p, *delta as u32);
                p.push(u8::from(*trackpad));
                51
            }
            Message::SeatReset => 52,
            Message::Input(Input::KeyboardState { modifiers, keys }) => {
                if keys.iter().any(|k| *k != 0 && !(4..=0xdf).contains(k)) {
                    return Err(Fault::Malformed);
                }
                p.push(*modifiers);
                p.extend_from_slice(keys);
                16
            }
            Message::Input(Input::TouchFrame {
                device,
                time,
                count,
                contacts,
                cancel,
            }) => {
                if *count > 16 || (*cancel && *count != 0) {
                    return Err(Fault::Malformed);
                }
                put(&mut p, *device);
                p.extend_from_slice(&time.to_le_bytes());
                p.extend_from_slice(&[*count, u8::from(*cancel)]);
                for (i, c) in contacts[..*count as usize].iter().enumerate() {
                    if contacts[..i].iter().any(|a| a.id == c.id) {
                        return Err(Fault::Malformed);
                    }
                    put(&mut p, c.id);
                    put(&mut p, c.x as u32);
                    put(&mut p, c.y as u32);
                }
                105
            }
            Message::Input(Input::Touch {
                device,
                id,
                x,
                y,
                phase,
                time,
            }) => {
                for n in [*device, *id, *x as u32, *y as u32] {
                    put(&mut p, n)
                }
                p.push(*phase as u8);
                p.extend_from_slice(&time.to_le_bytes());
                106
            }
            Message::EditorState(state) => {
                crate::input::put_state(&mut p, state)?;
                100
            }
            Message::InputContext { session, state } => {
                p.extend_from_slice(&session.to_le_bytes());
                crate::input::put_state(&mut p, state)?;
                101
            }
            Message::TextEdit(edit) => {
                crate::input::put_edit(&mut p, edit)?;
                102
            }
            Message::TextReply(reply) => {
                p.extend_from_slice(&reply.session.to_le_bytes());
                put(&mut p, reply.sequence);
                p.push(u8::from(reply.accepted));
                crate::input::put_state(&mut p, &reply.state)?;
                103
            }
            Message::PanelVisible(visible) => {
                p.push(u8::from(*visible));
                104
            }
            Message::Error(e) => {
                put(&mut p, *e as u32);
                12
            }
        };
        if p.len() + HEADER > MAX_PACKET {
            return Err(Fault::Limit);
        }
        let mut out = Vec::with_capacity(p.len() + HEADER);
        out.extend_from_slice(b"OSCR");
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&op.to_le_bytes());
        put(&mut out, self.serial);
        put(&mut out, self.window);
        put(&mut out, p.len() as u32);
        out.extend_from_slice(&p);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Fault> {
        if bytes.len() < HEADER || bytes.len() > MAX_PACKET || &bytes[..4] != b"OSCR" {
            return Err(Fault::Malformed);
        }
        if u16::from_le_bytes([bytes[4], bytes[5]]) != VERSION {
            return Err(Fault::Version);
        }
        if get(bytes, 16)? as usize != bytes.len() - HEADER {
            return Err(Fault::Malformed);
        }
        let p = &bytes[HEADER..];
        let op = u16::from_le_bytes([bytes[6], bytes[7]]);
        let message = match (op, p.len()) {
            (1 | 13, n) if (8..=8 + MAX_TITLE).contains(&n) => {
                let title = core::str::from_utf8(&p[8..]).map_err(|_| Fault::Malformed)?;
                if !title_valid(title) {
                    return Err(Fault::Malformed);
                }
                if op == 13 {
                    Message::CreateShared {
                        width: get(p, 0)?,
                        height: get(p, 4)?,
                        title: String::from(title),
                    }
                } else {
                    Message::Create {
                        width: get(p, 0)?,
                        height: get(p, 4)?,
                        title: String::from(title),
                    }
                }
            }
            (105, n) if n >= 14 && p[12] <= 16 && n == 14 + p[12] as usize * 12 => {
                let count = p[12];
                let cancel = boolean(p[13])?;
                if cancel && count != 0 {
                    return Err(Fault::Malformed);
                }
                let mut contacts = [TouchPoint::default(); 16];
                for i in 0..count as usize {
                    let at = 14 + i * 12;
                    let c = TouchPoint {
                        id: get(p, at)?,
                        x: get(p, at + 4)? as i32,
                        y: get(p, at + 8)? as i32,
                    };
                    if contacts[..i].iter().any(|a| a.id == c.id) {
                        return Err(Fault::Malformed);
                    }
                    contacts[i] = c;
                }
                Message::Input(Input::TouchFrame {
                    device: get(p, 0)?,
                    time: crate::input::u64_at(p, 4)?,
                    count,
                    contacts,
                    cancel,
                })
            }
            (106, 25) if p[16] <= 3 => Message::Input(Input::Touch {
                device: get(p, 0)?,
                id: get(p, 4)?,
                x: get(p, 8)? as i32,
                y: get(p, 12)? as i32,
                phase: match p[16] {
                    0 => TouchPhase::Down,
                    1 => TouchPhase::Move,
                    2 => TouchPhase::Up,
                    _ => TouchPhase::Cancel,
                },
                time: crate::input::u64_at(p, 17)?,
            }),
            (100, _) => Message::EditorState(crate::input::read_state(p)?),
            (101, n) if n >= 8 => Message::InputContext {
                session: crate::input::u64_at(p, 0)?,
                state: crate::input::read_state(&p[8..])?,
            },
            (102, _) => Message::TextEdit(crate::input::read_edit(p)?),
            (103, n) if n >= 14 => Message::TextReply(crate::input::TextReply {
                session: crate::input::u64_at(p, 0)?,
                sequence: get(p, 8)?,
                accepted: boolean(p[12])?,
                state: crate::input::read_state(&p[13..])?,
            }),
            (104, 1) => Message::PanelVisible(boolean(p[0])?),
            (2, 8) => Message::Created {
                width: get(p, 0)?,
                height: get(p, 4)?,
            },
            (3, n) if n >= 4 && n % 4 == 0 => {
                let mut pixels = Vec::with_capacity((n - 4) / 4);
                for at in (4..n).step_by(4) {
                    pixels.push(get(p, at)?);
                }
                Message::Upload {
                    offset: get(p, 0)?,
                    pixels,
                }
            }
            (14, 8) => Message::CreatedShared {
                width: get(p, 0)?,
                height: get(p, 4)?,
            },
            // No count to trust: the packet's length is the number of rectangles.
            (15, n) if n % PRESENT_RECT == 0 && n / PRESENT_RECT <= MAX_PRESENT_DAMAGE => {
                let mut damage = Vec::with_capacity(n / PRESENT_RECT);
                for rect in p.as_chunks::<PRESENT_RECT>().0 {
                    damage.push(Rect::new(
                        get(rect, 0)? as i32,
                        get(rect, 4)? as i32,
                        get(rect, 8)?,
                        get(rect, 12)?,
                    ));
                }
                Message::PresentShared { damage }
            }
            (18, 8) => Message::SetResizable {
                min_width: get(p, 0)?,
                min_height: get(p, 4)?,
            },
            (19, 12) => Message::Configure {
                generation: get(p, 0)?,
                width: get(p, 4)?,
                height: get(p, 8)?,
            },
            (20, 4) => Message::PresentConfigured {
                generation: get(p, 0)?,
            },
            (44, 0) => Message::AddSurface,
            (45, 4) => Message::SurfaceAdded { index: get(p, 0)? },
            (46, n) if n >= 4 && (n - 4) % PRESENT_RECT == 0 && (n - 4) / PRESENT_RECT <= MAX_PRESENT_DAMAGE => {
                let index = get(p, 0)?;
                if index >= MAX_SURFACES {
                    return Err(Fault::Malformed);
                }
                let mut damage = Vec::with_capacity((n - 4) / PRESENT_RECT);
                for rect in p[4..].as_chunks::<PRESENT_RECT>().0 {
                    damage.push(Rect::new(get(rect, 0)? as i32, get(rect, 4)? as i32, get(rect, 8)?, get(rect, 12)?));
                }
                Message::PresentSurface { index, damage }
            }
            (47, 4) => Message::SurfaceReleased { index: get(p, 0)? },
            (49, 4) => Message::Understands { features: get(p, 0)? },
            (48, 12) => Message::Adjusted {
                what: match get(p, 0)? {
                    1 => Adjustment::Size,
                    2 => Adjustment::Minimum,
                    _ => return Err(Fault::Malformed),
                },
                width: get(p, 4)?,
                height: get(p, 8)?,
            },
            (21, 12) => Message::Input(Input::Wheel {
                x: get(p, 0)? as i32,
                y: get(p, 4)? as i32,
                delta: get(p, 8)? as i32,
            }),
            (25, 8) => Message::Input(Input::SecondaryPress {
                x: get(p, 0)? as i32,
                y: get(p, 4)? as i32,
            }),
            (53, 8) => Message::Input(Input::SecondaryRelease {
                x: get(p, 0)? as i32,
                y: get(p, 4)? as i32,
            }),
            (22, 4) => Message::ClipboardOffer {
                len: get(p, 0)?,
            },
            (23, 0) => Message::ClipboardRequest,
            (26, 1) => Message::Connect { over: boolean(p[0])? },
            (30, 2) => Message::ConnectChild {
                modal: boolean(p[0])?,
                over: boolean(p[1])?,
            },
            (24, 4) => Message::ClipboardData {
                len: get(p, 0)?,
            },
            (25, 16) => {
                let buttons=get(p,0)?;
                let axes=core::array::from_fn(|i|i16::from_le_bytes([p[4+i*2],p[5+i*2]]));
                if buttons & !0x00ff_ffff != 0 || axes[4..].iter().any(|v| *v < 0) {
                    return Err(Fault::Malformed);
                }
                Message::Input(Input::Gamepad { buttons, axes })
            }
            (17, n) if n <= MAX_TITLE => {
                let title = core::str::from_utf8(p).map_err(|_| Fault::Malformed)?;
                if !title_valid(title) {
                    return Err(Fault::Malformed);
                }
                Message::SetTitle(String::from(title))
            }
            (35, 24) => {
                let (anchor_width, anchor_height) = (get(p, 8)?, get(p, 12)?);
                let (width, height) = (get(p, 16)?, get(p, 20)?);
                if !popup_size_valid(width, height)
                    || anchor_width > MAX_DIMENSION
                    || anchor_height > MAX_DIMENSION
                {
                    return Err(Fault::Malformed);
                }
                Message::CreatePopup {
                    anchor_x: get(p, 0)? as i32,
                    anchor_y: get(p, 4)? as i32,
                    anchor_width,
                    anchor_height,
                    width,
                    height,
                }
            }
            (36, 32) => {
                let (width, height) = (get(p, 8)?, get(p, 12)?);
                let (room_width, room_height) = (get(p, 24)?, get(p, 28)?);
                if !popup_size_valid(width, height) || room_width > MAX_DIMENSION || room_height > MAX_DIMENSION {
                    return Err(Fault::Malformed);
                }
                Message::PopupPlaced {
                    x: get(p, 0)? as i32,
                    y: get(p, 4)? as i32,
                    width,
                    height,
                    room_x: get(p, 16)? as i32,
                    room_y: get(p, 20)? as i32,
                    room_width,
                    room_height,
                }
            }
            (37, 1) => Message::SetCursor(match p[0] {
                0 => Cursor::Arrow,
                1 => Cursor::IBeam,
                2 => Cursor::Hand,
                3 => Cursor::ResizeHorizontal,
                4 => Cursor::ResizeVertical,
                5 => Cursor::Hidden,
                _ => return Err(Fault::Malformed),
            }),
            (38, n) if n >= 12 => {
                let (width, height) = (get(p, 0)?, get(p, 4)?);
                let title_len = get(p, 8)? as usize;
                if title_len > MAX_TITLE || title_len > n - 12 {
                    return Err(Fault::Malformed);
                }
                let (title, mask) = p[12..].split_at(title_len);
                let title = core::str::from_utf8(title).map_err(|_| Fault::Malformed)?;
                if !title_valid(title) || !title_mask_valid(width, height, mask.len()) {
                    return Err(Fault::Malformed);
                }
                Message::SetTitleMask {
                    title: String::from(title),
                    width,
                    height,
                    mask: Vec::from(mask),
                }
            }
            (39, 1) => Message::SetDirection { rtl: boolean(p[0])? },
            (16, 7) if p[1..].iter().all(|k| *k == 0 || (4..=0xdf).contains(k)) => {
                Message::Input(Input::KeyboardState {
                    modifiers: p[0],
                    keys: p[1..7].try_into().unwrap(),
                })
            }
            (50, 9) => Message::SeatMotion {
                dx: get(p, 0)? as i32,
                dy: get(p, 4)? as i32,
                down: boolean(p[8])?,
            },
            (51, 5) => Message::SeatWheel {
                delta: get(p, 0)? as i32,
                trackpad: boolean(p[4])?,
            },
            (52, 0) => Message::SeatReset,
            (4, 0) => Message::Present,
            (5, 0) => Message::FrameDone,
            (6, 0) => Message::Close,
            (7, 0) => Message::Closed,
            (8, 0) => Message::CloseRequested,
            (9, 1) => Message::Focus(boolean(p[0])?),
            (10, 9) => Message::Input(Input::Pointer {
                x: get(p, 0)? as i32,
                y: get(p, 4)? as i32,
                down: boolean(p[8])?,
            }),
            (11, 7) if valid_usage(p[4]) && p[6] & !MODS == 0 => Message::Input(Input::Key {
                logical: decode_key(get(p, 0)?)?,
                usage: p[4],
                state: decode_state(p[5])?,
                mods: Mods(p[6]),
            }),
            (40, 3) if valid_usage(p[0]) && p[0] != 0 => Message::Input(Input::SeatKey {
                usage: p[0],
                state: decode_state(p[1])?,
                modifiers: p[2],
            }),
            (41, n) if n > 0 => {
                let text = core::str::from_utf8(p).map_err(|_| Fault::Malformed)?;
                if !valid_text(text) {
                    return Err(Fault::Malformed);
                }
                Message::Text(String::from(text))
            }
            (42, n) if n >= 5 => Message::Preedit(decode_preedit(p)?),
            (43, 18) => {
                let caret_rect = Rect::new(
                    get(p, 2)? as i32,
                    get(p, 6)? as i32,
                    get(p, 10)?,
                    get(p, 14)?,
                );
                if caret_rect.w > MAX_DIMENSION || caret_rect.h > MAX_DIMENSION {
                    return Err(Fault::Malformed);
                }
                Message::TextState(TextState {
                    enabled: boolean(p[0])?,
                    content_type: match p[1] {
                        0 => ContentType::Text,
                        1 => ContentType::Password,
                        2 => ContentType::Number,
                        _ => return Err(Fault::Malformed),
                    },
                    caret_rect,
                })
            }
            (12, 4) => Message::Error(match get(p, 0)? {
                1 => Fault::Malformed,
                2 => Fault::Version,
                3 => Fault::Ownership,
                4 => Fault::Limit,
                5 => Fault::Geometry,
                6 => Fault::Unknown,
                _ => return Err(Fault::Malformed),
            }),
            _ => return Err(Fault::Malformed),
        };
        Ok(Self {
            serial: get(bytes, 8)?,
            window: get(bytes, 12)?,
            message,
        })
    }
}

/// Every modifier `Mods` knows.
const MODS: u8 = Mods::SHIFT | Mods::CTRL | Mods::ALT | Mods::SUPER | Mods::CAPS;

/// No physical key, or a keyboard's or its modifiers' usage.
fn valid_usage(usage: u8) -> bool {
    usage == 0 || (4..=0xe7).contains(&usage)
}

fn decode_state(n: u8) -> Result<KeyState, Fault> {
    match n {
        0 => Ok(KeyState::Press),
        1 => Ok(KeyState::Repeat),
        2 => Ok(KeyState::Release),
        _ => Err(Fault::Malformed),
    }
}

fn decode_preedit(p: &[u8]) -> Result<Preedit, Fault> {
    let cursor = get(p, 0)?;
    let count = p[4] as usize;
    let text_at = 5 + count * 5;
    let (Some(segments), Some(utf8)) = (p.get(5..text_at), p.get(text_at..)) else {
        return Err(Fault::Malformed);
    };
    let mut pieces = Vec::with_capacity(count);
    for segment in segments.as_chunks::<5>().0 {
        pieces.push(PreeditSegment {
            len: get(segment, 0)?,
            emphasis: boolean(segment[4])?,
        });
    }
    let preedit = Preedit {
        utf8: String::from(core::str::from_utf8(utf8).map_err(|_| Fault::Malformed)?),
        cursor: (cursor != NO_CURSOR).then_some(cursor),
        segments: pieces,
    };
    if preedit.valid() {
        Ok(preedit)
    } else {
        Err(Fault::Malformed)
    }
}

const FUNCTION_KEYS: u32 = 0x110100;

pub(crate) fn key_code(key: Key) -> u32 {
    match key {
        Key::Character(c) => c as u32,
        Key::Enter => 0x110000,
        Key::Backspace => 0x110001,
        Key::Delete => 0x110002,
        Key::Left => 0x110003,
        Key::Right => 0x110004,
        Key::Up => 0x110005,
        Key::Down => 0x110006,
        Key::Home => 0x110007,
        Key::End => 0x110008,
        Key::Tab => 0x110009,
        Key::Escape => 0x11000a,
        Key::PageUp => 0x11000b,
        Key::PageDown => 0x11000c,
        Key::Insert => 0x11000d,
        Key::PrintScreen => 0x11000e,
        Key::ScrollLock => 0x11000f,
        Key::Pause => 0x110010,
        Key::Menu => 0x110011,
        Key::CapsLock => 0x110012,
        Key::NumLock => 0x110013,
        Key::Shift => 0x110014,
        Key::Control => 0x110015,
        Key::Alt => 0x110016,
        Key::Super => 0x110017,
        Key::Dead => 0x110018,
        Key::Unidentified => 0x110019,
        Key::Back => 0x11001a,
        Key::Forward => 0x11001b,
        Key::VolumeUp => 0x11001c,
        Key::VolumeDown => 0x11001d,
        Key::Power => 0x11001e,
        Key::Function(n) => FUNCTION_KEYS + n as u32,
    }
}
pub(crate) fn decode_key(n: u32) -> Result<Key, Fault> {
    Ok(match n {
        0x110000 => Key::Enter,
        0x110001 => Key::Backspace,
        0x110002 => Key::Delete,
        0x110003 => Key::Left,
        0x110004 => Key::Right,
        0x110005 => Key::Up,
        0x110006 => Key::Down,
        0x110007 => Key::Home,
        0x110008 => Key::End,
        0x110009 => Key::Tab,
        0x11000a => Key::Escape,
        0x11000b => Key::PageUp,
        0x11000c => Key::PageDown,
        0x11000d => Key::Insert,
        0x11000e => Key::PrintScreen,
        0x11000f => Key::ScrollLock,
        0x110010 => Key::Pause,
        0x110011 => Key::Menu,
        0x110012 => Key::CapsLock,
        0x110013 => Key::NumLock,
        0x110014 => Key::Shift,
        0x110015 => Key::Control,
        0x110016 => Key::Alt,
        0x110017 => Key::Super,
        0x110018 => Key::Dead,
        0x110019 => Key::Unidentified,
        0x11001a => Key::Back,
        0x11001b => Key::Forward,
        0x11001c => Key::VolumeUp,
        0x11001d => Key::VolumeDown,
        0x11001e => Key::Power,
        n if (FUNCTION_KEYS + 1..=FUNCTION_KEYS + 24).contains(&n) => {
            Key::Function((n - FUNCTION_KEYS) as u8)
        }
        _ => Key::Character(
            char::from_u32(n)
                .filter(|c| !c.is_control())
                .ok_or(Fault::Malformed)?,
        ),
    })
}
