//! What the toolkit needs from a window system, and a headless one for tests.
use crate::{Cursor, Input, Preedit, Rect, TextState, widget::union};
use alloc::{collections::VecDeque, string::String, vec, vec::Vec};
use oscar_desktop::server::{BORDER, MIN_HEIGHT, MIN_WIDTH, POPUP_MARGIN, TITLE_H, place_popup};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendError {
    /// The window server went away or refused the window.
    Disconnected,
    /// The window server sent something this client can't read.
    Protocol,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    Input(Input),
    /// The user typed this.
    Text(String),
    /// What the user is composing is now this.
    Preedit(Preedit),
    TextEdit(oscar_desktop::input::TextEdit),
    Focus(bool),
    CloseRequested,
    /// Another thread called the program's waker.
    Woken,
    /// A channel added with the backend's own watch call is readable.
    Ready(u32),
    /// The user chose this size for the window, in physical pixels. The next frame must cover it.
    Resize { width: u32, height: u32 },
    /// The window is at another scale, as when it moves to a screen of another density or the user changes the
    /// display's scale, and has this size in physical pixels. The next frame must cover it.
    Rescale { scale: crate::Scale, width: u32, height: u32 },
    /// The answer to `request_clipboard`, from `take_clipboard`.
    Clipboard,
    /// The popup asked for is on the screen at `placed`, and a popup can go in `room`, in physical pixels relative to
    /// the window.
    PopupPlaced { placed: Rect, room: Rect },
    /// There's no popup for now. It can draw inside the window.
    PopupRefused,
    /// The window server closed the popup, as for a press outside it.
    PopupDismissed,
}

/// What a new window is to the one that opens it. Whichever it is, it stays above that window, comes
/// forward with it and closes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    /// That window takes no input until this closes. Opens centered over it.
    Modal,
    /// That window still works. Opens centered over it.
    Child,
    /// That window still works, and its content matters: opens beside it if there's room.
    Beside,
}

/// The key a program's shortcuts are written with, which is the one people press for them where it runs. Either works
/// for a shortcut (`Mods::shortcut`); this is only what menus and tooltips call it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShortcutKey {
    /// Command, as on dross and macOS: "Cmd+S".
    #[default]
    Command,
    /// Control, as on Windows and Linux: "Ctrl+S".
    Control,
}

pub trait Backend {
    fn show_input_panel(&mut self, _visible: bool) -> Result<(), BackendError> {
        Ok(())
    }
    fn dimensions(&self) -> Option<(u32, u32)> {
        None
    }
    fn set_text_input(
        &mut self,
        _state: Option<oscar_desktop::input::TextState>,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn reply_text_input(
        &mut self,
        _reply: oscar_desktop::input::TextReply,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    /// What to call the key the program's shortcuts are pressed with.
    fn shortcut_key(&self) -> ShortcutKey {
        ShortcutKey::Command
    }
    /// The next pending event, without waiting.
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError>;
    /// Whether the previous frame has been taken, so another may be presented.
    fn can_present(&self) -> bool;
    /// Publishes pixels; only `damage`, in physical pixels, differs from the previous frame.
    fn present(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError>;
    /// Sleeps until an event may be pending or `deadline` passes, in the clock of `now`.
    fn wait(&mut self, deadline: u64) -> Result<(), BackendError>;
    /// Monotonic nanoseconds.
    fn now(&self) -> u64;
    fn set_title(&mut self, _title: &str) -> Result<(), BackendError> {
        Ok(())
    }
    /// Lets the user resize the window, down to this size in physical pixels.
    fn set_resizable(&mut self, _min_width: u32, _min_height: u32) -> Result<(), BackendError> {
        Ok(())
    }
    /// Another window of this program, related to this one, whose `wait` this one's covers. Physical pixels. It comes
    /// with the size it got, which is smaller if the screen is.
    fn open_child(&self, width: u32, height: u32, title: &str, relation: Relation) -> Result<(Self, u32, u32), BackendError>
    where
        Self: Sized;
    /// Whether copied text reaches other programs. Otherwise it stays in this one.
    fn has_clipboard(&self) -> bool {
        false
    }
    /// Says what the user copied.
    fn set_clipboard(&mut self, _text: &str) -> Result<(), BackendError> {
        Ok(())
    }
    /// Asks for what's copied, for a `BackendEvent::Clipboard`.
    fn request_clipboard(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
    /// The text that a `BackendEvent::Clipboard` announced.
    fn take_clipboard(&mut self) -> String {
        String::new()
    }
    /// Says what the focused control wants from the keyboard.
    fn set_text_state(&mut self, _state: TextState) -> Result<(), BackendError> {
        Ok(())
    }
    /// Asks for a popup of this size against `anchor`, a rectangle of the window, all in physical pixels. It replaces any
    /// popup there is, which needs no new input from the user. True if `BackendEvent::PopupPlaced` or `PopupRefused` will
    /// answer. False if there are no popups here, and a popup draws inside the window. Input for it arrives in the
    /// window's coordinates, as if it were part of the window.
    fn open_popup(&mut self, _anchor: Rect, _width: u32, _height: u32) -> Result<bool, BackendError> {
        Ok(false)
    }
    /// Closes the popup, or stops waiting for one.
    fn close_popup(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
    /// Whether the popup's previous frame has been taken.
    fn popup_can_present(&self) -> bool {
        true
    }
    /// Like `present`, for the popup.
    fn present_popup(&mut self, _pixels: &[u32], _width: u32, _damage: &[Rect]) -> Result<(), BackendError> {
        Ok(())
    }
    /// What the pointer should look like over the window.
    fn set_cursor(&mut self, _cursor: Cursor) -> Result<(), BackendError> {
        Ok(())
    }
    /// What the pointer should look like over the popup, which starts with an arrow.
    fn set_popup_cursor(&mut self, _cursor: Cursor) -> Result<(), BackendError> {
        Ok(())
    }
    /// Sets the title with a mask of it, `width * height` bytes of coverage, to show instead of drawing it.
    fn set_title_mask(&mut self, title: &str, _width: u32, _height: u32, _mask: &[u8]) -> Result<(), BackendError> {
        self.set_title(title)
    }
    /// Mirrors the window's title tab and close box.
    fn set_direction(&mut self, _rtl: bool) -> Result<(), BackendError> {
        Ok(())
    }
    /// The title this window was opened for, which the toolkit has yet to send, as only it can draw it.
    fn take_initial_title(&mut self) -> Option<String> {
        None
    }
}

/// A popup of a [`Headless`] window.
#[derive(Default)]
pub struct HeadlessPopup {
    /// In physical pixels, relative to the window.
    pub rect: Rect,
    pub pixels: Vec<u32>,
    pub frames: u32,
    pub cursor: Cursor,
}

/// A window with no screen: time moves only when told, and frames are acknowledged by
/// [`Headless::acknowledge`]. Deterministic, so tests can compare pixels.
#[derive(Default)]
pub struct Headless {
    pub text_input: Option<oscar_desktop::input::TextState>,
    pub text_replies: Vec<oscar_desktop::input::TextReply>,
    pub panel_requests: Vec<bool>,
    pub pending: VecDeque<BackendEvent>,
    pub clock: u64,
    pub frames: u32,
    pub pixels: Vec<u32>,
    pub last_damage: Vec<Rect>,
    /// Hold frames unacknowledged, as a slow server does.
    pub hold_frames: bool,
    in_flight: bool,
    /// Set when `wait` would have slept with nothing pending.
    pub idle: bool,
    /// What `set_resizable` was last told.
    pub resizable: Option<(u32, u32)>,
    /// Acts as a window server's clipboard, holding this.
    pub system_clipboard: Option<String>,
    /// Acts as a window server's popups: the screen's size, and where the window's content is on it. With none, popups
    /// draw inside the window.
    pub popup_screen: Option<((u32, u32), Rect)>,
    /// Refuses popups, as a window server over budget does.
    pub refuse_popups: bool,
    /// Holds the popup's frames unacknowledged, as a slow server does.
    pub hold_popup_frames: bool,
    pub popup: Option<HeadlessPopup>,
    /// How many popups were asked for.
    pub popups_asked: u32,
    /// What `set_cursor` was last told, and how many times it's been told anything.
    pub cursor: Cursor,
    pub cursor_sends: u32,
    /// What `set_title` or `set_title_mask` was last told.
    pub title: String,
    pub title_mask: Option<(u32, u32, Vec<u8>)>,
    pub title_sends: u32,
    pub rtl: bool,
    /// The title to report it was opened for.
    pub initial_title: Option<String>,
    /// What it says shortcuts are pressed with.
    pub shortcut_key: ShortcutKey,
    /// Everything `set_text_state` was told, in order.
    pub text_states: Vec<TextState>,
    /// What it is to the window that opened it, if one did, and the title it asked for.
    pub related: Option<(Relation, String)>,
    /// Acts as a window server with no room: no more windows. Its children inherit this.
    pub refuse_windows: bool,
    /// Acts as a window server with a screen this size. Its children inherit this.
    pub screen: Option<(u32, u32)>,
}
impl Headless {
    pub fn acknowledge(&mut self) {
        self.in_flight = false;
    }
    /// Gives popups surfaces of their own, on a screen of this size with the window's content here.
    pub fn with_popups(screen: (u32, u32), window: Rect) -> Self {
        Self {
            popup_screen: Some((screen, window)),
            ..Self::default()
        }
    }
    /// Closes the popup, as a window server does for a press outside it.
    pub fn dismiss_popup(&mut self) {
        if self.popup.take().is_some() {
            self.pending.push_back(BackendEvent::PopupDismissed);
        }
    }
}
impl Backend for Headless {
    fn shortcut_key(&self) -> ShortcutKey {
        self.shortcut_key
    }
    fn set_text_input(
        &mut self,
        state: Option<oscar_desktop::input::TextState>,
    ) -> Result<(), BackendError> {
        self.text_input = state;
        Ok(())
    }
    fn reply_text_input(
        &mut self,
        reply: oscar_desktop::input::TextReply,
    ) -> Result<(), BackendError> {
        self.text_input = reply.state.clone();
        self.text_replies.push(reply);
        Ok(())
    }
    fn show_input_panel(&mut self, visible: bool) -> Result<(), BackendError> {
        self.panel_requests.push(visible);
        Ok(())
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        Ok(self.pending.pop_front())
    }
    fn can_present(&self) -> bool {
        !self.in_flight
    }
    fn present(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        if self.pixels.len() != pixels.len() {
            self.pixels = vec![0; pixels.len()];
        }
        // Only what's declared damaged arrives, so a wrong damage list shows up in comparisons.
        for rect in damage {
            for y in rect.y..rect.y + rect.h as i32 {
                let start = y as usize * width as usize + rect.x as usize;
                self.pixels[start..start + rect.w as usize]
                    .copy_from_slice(&pixels[start..start + rect.w as usize]);
            }
        }
        self.last_damage = damage.to_vec();
        self.frames += 1;
        self.in_flight = self.hold_frames;
        Ok(())
    }
    fn wait(&mut self, deadline: u64) -> Result<(), BackendError> {
        if self.pending.is_empty() {
            self.idle = true;
            if deadline != u64::MAX {
                self.clock = self.clock.max(deadline);
            }
        }
        Ok(())
    }
    fn now(&self) -> u64 {
        self.clock
    }
    fn set_resizable(&mut self, min_width: u32, min_height: u32) -> Result<(), BackendError> {
        self.resizable = Some((min_width, min_height));
        Ok(())
    }
    fn open_child(&self, width: u32, height: u32, title: &str, relation: Relation) -> Result<(Self, u32, u32), BackendError> {
        if self.refuse_windows || width < MIN_WIDTH || height < MIN_HEIGHT {
            return Err(BackendError::Disconnected);
        }
        let (most_w, most_h) = self.screen.map_or((u32::MAX, u32::MAX), |(w, h)| {
            (w.saturating_sub(BORDER * 2), h.saturating_sub(TITLE_H + BORDER))
        });
        let child = Self {
            clock: self.clock,
            related: Some((relation, String::from(title))),
            screen: self.screen,
            initial_title: Some(String::from(title)),
            popup_screen: self.popup_screen,
            refuse_popups: self.refuse_popups,
            ..Self::default()
        };
        Ok((child, width.min(most_w), height.min(most_h)))
    }
    fn has_clipboard(&self) -> bool {
        self.system_clipboard.is_some()
    }
    fn set_clipboard(&mut self, text: &str) -> Result<(), BackendError> {
        self.system_clipboard = Some(String::from(text));
        Ok(())
    }
    fn request_clipboard(&mut self) -> Result<(), BackendError> {
        self.pending.push_back(BackendEvent::Clipboard);
        Ok(())
    }
    fn take_clipboard(&mut self) -> String {
        self.system_clipboard.clone().unwrap_or_default()
    }
    fn open_popup(&mut self, anchor: Rect, width: u32, height: u32) -> Result<bool, BackendError> {
        let Some((screen, window)) = self.popup_screen else {
            return Ok(false);
        };
        self.popups_asked += 1;
        let old = self.popup.take();
        if self.refuse_popups {
            self.pending.push_back(BackendEvent::PopupRefused);
            return Ok(true);
        }
        let within = old.map_or(window, |old| {
            union(window, Rect::new(old.rect.x + window.x, old.rect.y + window.y, old.rect.w, old.rect.h))
        });
        let placed = place_popup(window, within, anchor, width, height, self.rtl, screen);
        let rect = Rect::new(placed.x - window.x, placed.y - window.y, placed.w, placed.h);
        self.popup = Some(HeadlessPopup {
            rect,
            pixels: vec![0; placed.w as usize * placed.h as usize],
            frames: 0,
            cursor: Cursor::Arrow,
        });
        let room = Rect::new(
            -window.x,
            -window.y,
            screen.0.saturating_sub(POPUP_MARGIN),
            screen.1.saturating_sub(POPUP_MARGIN),
        );
        self.pending.push_back(BackendEvent::PopupPlaced { placed: rect, room });
        Ok(true)
    }
    fn close_popup(&mut self) -> Result<(), BackendError> {
        self.popup = None;
        Ok(())
    }
    fn popup_can_present(&self) -> bool {
        !self.hold_popup_frames
    }
    fn present_popup(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        let Some(popup) = &mut self.popup else {
            return Ok(());
        };
        for rect in damage {
            for y in rect.y..rect.y + rect.h as i32 {
                let start = y as usize * width as usize + rect.x as usize;
                popup.pixels[start..start + rect.w as usize]
                    .copy_from_slice(&pixels[start..start + rect.w as usize]);
            }
        }
        popup.frames += 1;
        Ok(())
    }
    fn set_cursor(&mut self, cursor: Cursor) -> Result<(), BackendError> {
        self.cursor = cursor;
        self.cursor_sends += 1;
        Ok(())
    }
    fn set_popup_cursor(&mut self, cursor: Cursor) -> Result<(), BackendError> {
        if let Some(popup) = &mut self.popup {
            popup.cursor = cursor;
        }
        Ok(())
    }
    fn set_title(&mut self, title: &str) -> Result<(), BackendError> {
        self.title = String::from(title);
        self.title_mask = None;
        self.title_sends += 1;
        Ok(())
    }
    fn set_title_mask(&mut self, title: &str, width: u32, height: u32, mask: &[u8]) -> Result<(), BackendError> {
        self.title = String::from(title);
        self.title_mask = Some((width, height, mask.to_vec()));
        self.title_sends += 1;
        Ok(())
    }
    fn set_direction(&mut self, rtl: bool) -> Result<(), BackendError> {
        self.rtl = rtl;
        Ok(())
    }
    fn take_initial_title(&mut self) -> Option<String> {
        self.initial_title.take()
    }
    fn set_text_state(&mut self, state: TextState) -> Result<(), BackendError> {
        self.text_states.push(state);
        Ok(())
    }
}
