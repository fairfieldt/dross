//! What the toolkit needs from a window system, and a headless one for tests.
use crate::{Input, Rect};
use alloc::{collections::VecDeque, string::String, vec, vec::Vec};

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
    TextEdit(oscar_desktop::input::TextEdit),
    Focus(bool),
    CloseRequested,
    /// Another thread called the program's waker.
    Woken,
    /// A channel added with the backend's own watch call is readable.
    Ready(u32),
    /// The user chose this size for the window, in physical pixels. The next frame must cover it.
    Resize { width: u32, height: u32 },
    /// The answer to `request_clipboard`, from `take_clipboard`.
    Clipboard,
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
}
impl Headless {
    pub fn acknowledge(&mut self) {
        self.in_flight = false;
    }
}
impl Backend for Headless {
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
}
