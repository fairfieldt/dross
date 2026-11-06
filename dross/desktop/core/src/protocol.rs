//! Versioned little-endian messages; never cast untrusted bytes to Rust structs.
use alloc::{string::String, vec::Vec};

/// Change this with any change to the messages. Programs and the window server must have the same one, and shipped
/// programs are kept by it, so that a window server only finds those made for it.
pub const VERSION: u16 = 2;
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods(pub u8);
impl Mods {
    pub const SHIFT: u8 = 1;
    pub const CTRL: u8 = 2;
    pub const ALT: u8 = 4;
    /// The Command or Windows key.
    pub const SUPER: u8 = 8;
    pub fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }
    /// The modifier application shortcuts use. Super is the primary one; Ctrl works too, as PC
    /// keyboards teach, except in a terminal, which passes Ctrl through to the shell.
    pub fn shortcut(self) -> bool {
        self.has(Self::SUPER) || self.has(Self::CTRL)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Pointer {
        x: i32,
        y: i32,
        down: bool,
    },
    Key {
        key: Key,
        mods: Mods,
    },
    /// The wheel turned, `delta` notches away from the user if positive. From the seat, `x` and `y`
    /// are zero; a window hears where the pointer is on it.
    Wheel {
        x: i32,
        y: i32,
        delta: i32,
    },
    /// The mouse's other button was pressed, usually to ask for a context menu. From the seat, `x`
    /// and `y` are zero; a window hears where the pointer is on it.
    SecondaryPress {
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
    /// The client promises not to write again until the matching FrameDone.
    PresentShared,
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
    /// `PresentShared` for a frame on the surface of this `Configure`, which also takes the size.
    PresentConfigured {
        generation: u32,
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
            Message::PresentShared => 15,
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
            Message::Input(Input::Key { key, mods }) => {
                put(&mut p, key_code(*key));
                p.push(mods.0);
                11
            }
            Message::Input(Input::KeyboardState { modifiers, keys }) => {
                if keys.iter().any(|k| *k != 0 && !(4..=0xdf).contains(k)) {
                    return Err(Fault::Malformed);
                }
                p.push(*modifiers);
                p.extend_from_slice(keys);
                16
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
            (15, 0) => Message::PresentShared,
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
            (21, 12) => Message::Input(Input::Wheel {
                x: get(p, 0)? as i32,
                y: get(p, 4)? as i32,
                delta: get(p, 8)? as i32,
            }),
            (25, 8) => Message::Input(Input::SecondaryPress {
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
            (11, 5) if p[4] & !15 == 0 => Message::Input(Input::Key {
                key: decode_key(get(p, 0)?)?,
                mods: Mods(p[4]),
            }),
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

fn key_code(key: Key) -> u32 {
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
    }
}
fn decode_key(n: u32) -> Result<Key, Fault> {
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
        _ => Key::Character(
            char::from_u32(n)
                .filter(|c| !c.is_control())
                .ok_or(Fault::Malformed)?,
        ),
    })
}
