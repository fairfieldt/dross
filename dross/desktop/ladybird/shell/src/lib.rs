//! Native Oscar controls and presentation for Ladybird's C++ frontend.
//! The engine owns navigation and tabs; this adapter owns no browser authority.
#![cfg_attr(not(target_os = "dross"), allow(dead_code))]
use oscar_browser_shell::chrome::{Action, Chrome, Effects, PageEvent, PageFrame};
#[cfg(any(target_os = "dross", test))]
use oscar_browser_shell::chrome::{Event, Tab, TabId};
use oscar_desktop::protocol::{Input, Key, KeyState};
use std::{collections::VecDeque, sync::Arc};

#[cfg(target_os = "dross")]
mod native;
#[cfg(target_os = "dross")]
pub use native::*;

pub const INVALID: i32 = -1;
pub const PLATFORM: i32 = -2;
pub const STALE: i32 = -3;
pub const OVERFLOW: i32 = -4;
const MAX_EVENTS: usize = 256;

fn window_title(title: &str) -> String {
    let mut title: String = title.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect();
    let end = oscar_text::clean::snap_to_grapheme(&title, oscar_desktop::protocol::MAX_TITLE);
    title.truncate(end);
    if title.trim().is_empty() { "Ladybird".into() } else { title }
}

/// UTF-8 bytes, not NUL terminated. A null pointer is valid only for an empty slice.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    pub data: *const u8,
    pub len: usize,
}
impl Default for Bytes {
    fn default() -> Self {
        Self {
            data: std::ptr::null(),
            len: 0,
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Touch {
    pub id: u32,
    pub x: i32,
    pub y: i32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Segment {
    pub bytes: u32,
    pub emphasis: u32,
}
/// Event payload has the ABI documented in include/oscar_ladybird.h.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EngineEvent {
    pub kind: u32,
    pub flags: u32,
    pub tab: u64,
    pub generation: u64,
    pub time: u64,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub code: u32,
    pub modifiers: u32,
    pub device: u32,
    pub count: u32,
    pub text: Bytes,
    pub touches: [Touch; 16],
    pub segments: [Segment; 32],
}
#[repr(C)]
pub struct EngineTab {
    pub id: u64,
    pub title: Bytes,
    pub url: Bytes,
    pub flags: u32,
}
#[repr(C)]
pub struct EngineChoice {
    pub id: u32,
    pub flags: u32,
    pub label: Bytes,
    pub group: Bytes,
}
const _: () = {
    assert!(std::mem::size_of::<EngineChoice>() == 40);
    assert!(std::mem::offset_of!(EngineChoice, label) == 8);
    assert!(std::mem::offset_of!(EngineChoice, group) == 24);
};
struct OwnedEvent {
    event: EngineEvent,
    text: String,
}
impl OwnedEvent {
    fn new(kind: u32, tab: u64) -> Self {
        Self {
            event: EngineEvent {
                kind,
                tab,
                ..Default::default()
            },
            text: String::new(),
        }
    }
}

struct Shell {
    chrome: Chrome,
    generation: u64,
    page: Option<Vec<u8>>,
    pixels: Vec<u32>,
    events: VecDeque<OwnedEvent>,
    pending_text_key: Option<OwnedEvent>,
    redraw: bool,
    width: u32,
    height: u32,
}
impl Shell {
    fn new(font: &[u8], width: u32, height: u32) -> Result<(Self, Effects), i32> {
        let mut text = oscar_text::TextSystem::new(4 << 20);
        if text.register_owned(Arc::from(font)).is_empty() {
            return Err(INVALID);
        }
        let chrome = Chrome::new(text, oscar_intl::Intl::new(&["en"])).map_err(|_| PLATFORM)?;
        let mut shell = Self {
            chrome,
            generation: 0,
            page: None,
            pixels: Vec::new(),
            events: VecDeque::new(),
            pending_text_key: None,
            redraw: true,
            width: 0,
            height: 0,
        };
        let effects = shell.resize(width, height)?;
        Ok((shell, effects))
    }
    fn flush_text_key(&mut self) -> Result<(), i32> {
        if let Some(key) = self.pending_text_key.take() {
            if self.events.len() == MAX_EVENTS { return Err(OVERFLOW); }
            self.events.push_back(key);
        }
        Ok(())
    }
    fn enqueue(&mut self, mut value: OwnedEvent) -> Result<(), i32> {
        // Oscar sends logical KEY then its committed TEXT in channel order.
        // Retain one key across polls, never a time window or a matching-string
        // heuristic: dead keys may commit a different or multi-scalar string.
        if value.event.kind == 23 && self.pending_text_key.as_ref().is_some_and(|key| key.event.tab == value.event.tab) {
            let mut key = self.pending_text_key.take().unwrap();
            key.text = value.text;
            self.events.push_back(key);
            return Ok(());
        }
        // Presentation bookkeeping can arrive between the two native messages.
        // Input, focus, preedit and browser actions end the old key sequence.
        if !matches!(value.event.kind, 1 | 3) { self.flush_text_key()?; }
        if self.events.len() + usize::from(self.pending_text_key.is_some()) == MAX_EVENTS {
            return Err(OVERFLOW);
        }
        if value.event.kind == 22 {
            value.event.count = 1; // Explicit text, including empty: no character fallback.
            let mods = oscar_desktop::protocol::Mods(value.event.modifiers as u8);
            let printable = char::from_u32(value.event.code).is_some_and(|ch| !ch.is_control());
            if value.event.flags <= 1 && (printable || value.event.code == logical_key(Key::Dead))
                && !mods.shortcut() && !mods.has(oscar_desktop::protocol::Mods::ALT)
            {
                self.pending_text_key = Some(value);
                return Ok(());
            }
        }
        self.events.push_back(value);
        Ok(())
    }
    #[cfg(any(target_os = "dross", test))]
    fn input(&mut self, event: Event, now: u64) -> Result<Effects, i32> {
        // Flush even input consumed by chrome (for example a tab shortcut).
        // A pending page key must never follow focus into a different view.
        if !matches!(event, Event::Text(_)) { self.flush_text_key()?; }
        self.chrome.event(event, now).map_err(|_| PLATFORM)
    }
    fn resize(&mut self, width: u32, height: u32) -> Result<Effects, i32> {
        if !(120..=8192).contains(&width) || !(180..=8192).contains(&height) {
            return Err(INVALID);
        }
        let effects = self.chrome.resize(width, height).map_err(|_| PLATFORM)?;
        self.width = width;
        self.height = height;
        self.generation = self.generation.checked_add(1).ok_or(OVERFLOW)?;
        self.page = None;
        self.redraw = true;
        let viewport = self.chrome.viewport();
        let mut event = OwnedEvent::new(1, self.chrome.active().map_or(0, |id| id.0));
        event.event.generation = self.generation;
        event.event.width = viewport.w;
        event.event.height = viewport.h;
        self.enqueue(event)?;
        Ok(effects)
    }
    fn frame(&mut self, generation: u64, width: u32, height: u32, bytes: &[u8]) -> Result<(), i32> {
        let viewport = self.chrome.viewport();
        if generation != self.generation || (width, height) != (viewport.w, viewport.h) {
            return Err(STALE);
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(INVALID)?;
        if bytes.len() != expected {
            return Err(INVALID);
        }
        self.page = Some(bytes.to_vec());
        self.redraw = true;
        Ok(())
    }
    fn compose(&mut self) -> Result<(), i32> {
        let viewport = self.chrome.viewport();
        self.chrome
            .compose(
                self.page.as_deref().map(|rgba| PageFrame {
                    width: viewport.w,
                    height: viewport.h,
                    rgba,
                }),
                &mut self.pixels,
            )
            .map_err(|_| INVALID)
    }
    fn effects(&mut self, effects: &mut Effects) -> Result<(), i32> {
        self.redraw |= effects.redraw;
        for command in &effects.commands {
            if let oscar_browser_shell::chrome::Command::PageFocus(focused) = command {
                let mut event = OwnedEvent::new(25, self.chrome.active().map_or(0, |id| id.0));
                event.event.flags = u32::from(*focused);
                self.enqueue(event)?;
            }
        }
        for action in effects.actions.drain(..) {
            let (kind, tab, text) = match action {
                Action::Navigate { tab, url } => (10, tab.0, url),
                Action::Back(tab) => (11, tab.0, String::new()),
                Action::Forward(tab) => (12, tab.0, String::new()),
                Action::Reload(tab) => (13, tab.0, String::new()),
                Action::NewTab => (14, 0, String::new()),
                Action::Activate(tab) => (15, tab.0, String::new()),
                Action::Close(tab) => (16, tab.0, String::new()),
            };
            let mut event = OwnedEvent::new(kind, tab);
            event.text = text;
            self.enqueue(event)?;
        }
        let tab = self.chrome.active().map_or(0, |id| id.0);
        for page in effects.page_events.drain(..) {
            let mut out = OwnedEvent::new(0, tab);
            match page {
                PageEvent::Text(text) => {
                    out.event.kind = 23;
                    out.text = text;
                }
                PageEvent::Preedit(preedit) => {
                    out.event.kind = 24;
                    out.text = preedit.utf8;
                    out.event.code = preedit.cursor.unwrap_or(u32::MAX);
                    out.event.count = preedit.segments.len() as u32;
                    for (dst, src) in out.event.segments.iter_mut().zip(preedit.segments) {
                        *dst = Segment {
                            bytes: src.len,
                            emphasis: u32::from(src.emphasis),
                        };
                    }
                }
                PageEvent::Focus(focused) => {
                    out.event.kind = 25;
                    out.event.flags = focused.into();
                }
                PageEvent::Input(input) => match input {
                    Input::Pointer { x, y, down } => {
                        out.event.kind = 20;
                        out.event.x = x;
                        out.event.y = y;
                        out.event.flags = down.into();
                    }
                    Input::Wheel { x, y, delta } => {
                        out.event.kind = 21;
                        out.event.x = x;
                        out.event.y = y;
                        out.event.code = delta as u32;
                    }
                    Input::Key {
                        usage,
                        logical,
                        state,
                        mods,
                    } => {
                        out.event.kind = 22;
                        out.event.device = usage.into();
                        out.event.code = logical_key(logical);
                        out.event.flags = match state {
                            KeyState::Press => 0,
                            KeyState::Repeat => 1,
                            KeyState::Release => 2,
                        };
                        out.event.modifiers = mods.0.into();
                    }
                    Input::SecondaryPress { x, y } => {
                        out.event.kind = 26;
                        out.event.x = x;
                        out.event.y = y;
                    }
                    Input::Touch {
                        device,
                        id,
                        x,
                        y,
                        phase,
                        time,
                    } => {
                        out.event.kind = 27;
                        out.event.device = device;
                        out.event.code = id;
                        out.event.x = x;
                        out.event.y = y;
                        out.event.flags = phase as u32;
                        out.event.time = time;
                    }
                    Input::TouchFrame {
                        device,
                        time,
                        count,
                        contacts,
                        cancel,
                    } => {
                        out.event.kind = 28;
                        out.event.device = device;
                        out.event.time = time;
                        out.event.count = count.into();
                        out.event.flags = cancel.into();
                        for (dst, src) in out.event.touches.iter_mut().zip(contacts) {
                            *dst = Touch {
                                id: src.id,
                                x: src.x,
                                y: src.y,
                            };
                        }
                    }
                    // These are seat/device reports, not browser DOM input, and the window doesn't ask for the release.
                    Input::SeatKey { .. }
                    | Input::KeyboardState { .. }
                    | Input::Gamepad { .. }
                    | Input::SecondaryRelease { .. } => {
                        continue;
                    }
                },
            }
            self.enqueue(out)?;
        }
        Ok(())
    }
}
fn browser_command(key: Key, mods: oscar_desktop::protocol::Mods) -> Option<(u32, u32, u32)> {
    use oscar_desktop::protocol::Mods;
    if key == Key::Function(4) && mods.has(Mods::ALT) { return Some((2, 0, 0)); }
    if !mods.shortcut() || mods.has(Mods::ALT) { return None; }
    Some(match key {
        Key::Character('t' | 'T') if mods.has(Mods::SHIFT) => (17, 0, 0),
        Key::Character('j' | 'J') => (18, 0, 0),
        Key::Character('f' | 'F') => (36, 0, 0),
        Key::Character('g' | 'G') => (37, 0, u32::from(mods.has(Mods::SHIFT))),
        Key::Character('+' | '=') => (38, 1, 0),
        Key::Character('-') => (38, (-1i32) as u32, 0),
        Key::Character('0') => (38, 0, 0),
        _ => return None,
    })
}

fn logical_key(key: Key) -> u32 {
    use Key::*;
    let named = match key {
        Character(c) => return c as u32,
        Enter => 0,
        Backspace => 1,
        Delete => 2,
        Left => 3,
        Right => 4,
        Up => 5,
        Down => 6,
        Home => 7,
        End => 8,
        Tab => 9,
        Escape => 10,
        PageUp => 11,
        PageDown => 12,
        Insert => 13,
        Function(n) => return 0x110100 + u32::from(n),
        PrintScreen => 14,
        ScrollLock => 15,
        Pause => 16,
        Menu => 17,
        Back => 18,
        Forward => 19,
        VolumeUp => 20,
        VolumeDown => 21,
        Power => 22,
        CapsLock => 23,
        NumLock => 24,
        Shift => 25,
        Control => 26,
        Alt => 27,
        Super => 28,
        Dead => 29,
        Unidentified => 30,
    };
    0x110000 + named
}

#[cfg(test)]
mod tests;
