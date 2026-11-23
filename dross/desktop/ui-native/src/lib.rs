//! oscar-ui on dross: a window through the window server's channel, in native and Linux programs.
#![no_std]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::window::{Event as WindowEvent, Window};
use oscar_ui::{Backend, BackendError, BackendEvent, Cursor, Rect, Relation, TextState};

use core::sync::atomic::{AtomicU16, Ordering};
use oscar_desktop::settings::Appearance;

// Bootstrap sets both together before an app opens windows; the two shell services update on change.
static APPEARANCE: AtomicU16 = AtomicU16::new(13);
pub fn set_appearance(style: Appearance) {
    APPEARANCE.store(u16::from(style.text_size) | (u16::from(style.strong_focus) << 8), Ordering::Relaxed);
}
pub fn appearance() -> Appearance {
    let value = APPEARANCE.load(Ordering::Relaxed);
    Appearance { text_size: value as u8, strong_focus: value >> 8 != 0 }
}

const WINDOW_BIT: u64 = 1;
const WAKE_BIT: u64 = 2;
const FIRST_SOURCE: u32 = 2;

/// A window on the dross window server.
pub struct WindowBackend {
    window: Window,
    notify: Handle,
    bits: u64,
    next_source: u32,
    pasted: String,
    /// The title the toolkit has yet to draw and send.
    title: Option<String>,
}

/// Wakes a program's event loop from another thread.
#[derive(Clone, Copy)]
pub struct Waker(Handle);
impl Waker {
    pub fn wake(&self) {
        let _ = sys::notify_signal(self.0, WAKE_BIT);
    }
}

fn disconnected(_: Error) -> BackendError {
    BackendError::Disconnected
}

impl WindowBackend {
    /// Asks the window server on `channel` for a window. The title is the program's to translate, and any text will do.
    pub fn open(channel: Handle, width: u32, height: u32, title: &str) -> Result<Self, Error> {
        Self::open_shared(channel, width, height, title, sys::notify_create()?)
    }

    /// Like `open`, waking `notify`, so that one thread can wait on several windows.
    pub fn open_shared(
        channel: Handle,
        width: u32,
        height: u32,
        title: &str,
        notify: Handle,
    ) -> Result<Self, Error> {
        sys::channel_bind(channel, notify, WINDOW_BIT)?;
        // Only the toolkit can draw the title, so it opens with none, and `Ui::open` sends it.
        let window = Window::open(channel, width, height, "")?;
        Ok(Self {
            window,
            notify,
            bits: 0,
            next_source: FIRST_SOURCE,
            pasted: String::new(),
            title: Some(String::from(title)),
        })
    }

    /// Another window of this program, on top of this one if `over`, else wherever there's room. It wakes the same
    /// notification, so that this one's `wait` covers both. A program with two windows must ask each `Ui` what's there
    /// without waiting, then wait once.
    pub fn open_another(&self, width: u32, height: u32, title: &str, over: bool) -> Result<Self, Error> {
        Self::open_shared(self.window.connection(over)?, width, height, title, self.notify)
    }

    pub fn set_pinch_zoom(&self, enabled: bool) -> Result<(), Error> {
        self.window.set_pinch_zoom(enabled)
    }

    /// Give the system file picker a connection for a modal window over this one.
    pub fn picker_window(&self) -> Result<Handle, Error> {
        self.window.child_connection(true, true)
    }

    pub fn window_id(&self) -> u32 { self.window.id() }

    pub fn waker(&self) -> Waker {
        Waker(self.notify)
    }

    /// Reports `Event::Ready` with the returned number when `channel` is readable. Reading it is
    /// up to the program, which must drain it, as it reports only new messages.
    pub fn watch(&mut self, channel: Handle) -> Result<u32, Error> {
        if self.next_source >= 64 {
            return Err(Error::NoResources);
        }
        let source = self.next_source;
        sys::channel_bind(channel, self.notify, 1 << source)?;
        self.next_source += 1;
        Ok(source)
    }
}

impl Backend for WindowBackend {
    fn show_input_panel(&mut self, visible: bool) -> Result<(), BackendError> {
        self.window
            .send_message(oscar_desktop::protocol::Message::PanelVisible(visible))
            .map_err(disconnected)
    }
    fn appearance(&self) -> Appearance { appearance() }
    fn dimensions(&self) -> Option<(u32, u32)> {
        Some(self.window.dimensions())
    }
    fn set_text_input(
        &mut self,
        state: Option<oscar_desktop::input::TextState>,
    ) -> Result<(), BackendError> {
        self.window
            .send_message(oscar_desktop::protocol::Message::EditorState(state))
            .map_err(disconnected)
    }
    fn reply_text_input(
        &mut self,
        reply: oscar_desktop::input::TextReply,
    ) -> Result<(), BackendError> {
        self.window
            .send_message(oscar_desktop::protocol::Message::TextReply(reply))
            .map_err(disconnected)
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        if self.bits & WAKE_BIT != 0 {
            self.bits &= !WAKE_BIT;
            return Ok(Some(BackendEvent::Woken));
        }
        let sources = self.bits & !(WINDOW_BIT | WAKE_BIT);
        if sources != 0 {
            let source = sources.trailing_zeros();
            self.bits &= !(1 << source);
            return Ok(Some(BackendEvent::Ready(source)));
        }
        // The notification is only a hint; the channel says what's really there.
        loop {
            match self.window.poll(0) {
                Ok(None) => continue,
                Ok(Some(WindowEvent::TextEdit(edit))) => {
                    return Ok(Some(BackendEvent::TextEdit(edit)));
                }
                Ok(Some(WindowEvent::InputContext { .. } | WindowEvent::TextReply(_))) => {
                    return Err(BackendError::Protocol);
                }
                Ok(Some(WindowEvent::Input(input))) => return Ok(Some(BackendEvent::Input(input))),
                Ok(Some(WindowEvent::Text(text))) => return Ok(Some(BackendEvent::Text(text))),
                Ok(Some(WindowEvent::Preedit(preedit))) => {
                    return Ok(Some(BackendEvent::Preedit(preedit)));
                }
                Ok(Some(WindowEvent::Focus(focused))) => {
                    return Ok(Some(BackendEvent::Focus(focused)));
                }
                Ok(Some(WindowEvent::Close)) => return Ok(Some(BackendEvent::CloseRequested)),
                Ok(Some(WindowEvent::Clipboard(text))) => {
                    self.pasted = text;
                    return Ok(Some(BackendEvent::Clipboard));
                }
                Ok(Some(WindowEvent::Resized { width, height })) => {
                    return Ok(Some(BackendEvent::Resize { width, height }));
                }
                Ok(Some(WindowEvent::PopupPlaced { placed, room })) => {
                    return Ok(Some(BackendEvent::PopupPlaced { placed, room }));
                }
                Ok(Some(WindowEvent::PopupRefused)) => return Ok(Some(BackendEvent::PopupRefused)),
                Ok(Some(WindowEvent::PopupDismissed)) => {
                    return Ok(Some(BackendEvent::PopupDismissed));
                }
                // The size it was given is the window's from the start, and a lowered minimum needs nothing.
                Ok(Some(WindowEvent::Adjusted { .. })) => {}
                Err(Error::ShouldWait | Error::TimedOut) => return Ok(None),
                Err(Error::PeerClosed) => return Err(BackendError::Disconnected),
                Err(_) => return Err(BackendError::Protocol),
            }
        }
    }
    fn can_present(&self) -> bool {
        self.window.can_present()
    }
    fn present(
        &mut self,
        pixels: &[u32],
        width: u32,
        damage: &[Rect],
    ) -> Result<(), BackendError> {
        self.window
            .present_damage(pixels, width, damage)
            .map_err(disconnected)
    }
    fn wait(&mut self, deadline: u64) -> Result<(), BackendError> {
        match sys::notify_wait(self.notify, deadline) {
            Ok(bits) => {
                self.bits |= bits;
                Ok(())
            }
            Err(Error::TimedOut | Error::ShouldWait) => Ok(()),
            Err(e) => Err(disconnected(e)),
        }
    }
    fn now(&self) -> u64 {
        sys::clock()
    }
    fn open_child(&self, width: u32, height: u32, title: &str, relation: Relation) -> Result<(Self, u32, u32), BackendError> {
        let (modal, over) = match relation {
            Relation::Modal => (true, true),
            Relation::Child => (false, true),
            Relation::Beside => (false, false),
        };
        let channel = self.window.child_connection(modal, over).map_err(disconnected)?;
        let child = Self::open_shared(channel, width, height, title, self.notify).map_err(disconnected)?;
        let (width, height) = child.window.dimensions();
        Ok((child, width, height))
    }
    fn set_title(&mut self, title: &str) -> Result<(), BackendError> {
        self.window.set_title(title).map_err(disconnected)
    }
    fn has_clipboard(&self) -> bool {
        true
    }
    fn set_clipboard(&mut self, text: &str) -> Result<(), BackendError> {
        // Too much to copy leaves what was there.
        match self.window.set_clipboard(text) {
            Err(Error::InvalidArgs) => Ok(()),
            result => result.map_err(disconnected),
        }
    }
    fn request_clipboard(&mut self) -> Result<(), BackendError> {
        self.window.request_clipboard().map_err(disconnected)
    }
    fn take_clipboard(&mut self) -> String {
        core::mem::take(&mut self.pasted)
    }
    fn set_resizable(&mut self, min_width: u32, min_height: u32) -> Result<(), BackendError> {
        self.window
            .set_resizable(min_width, min_height)
            .map_err(disconnected)
    }
    fn open_popup(&mut self, anchor: Rect, width: u32, height: u32) -> Result<bool, BackendError> {
        // A request that can't go out is one the window draws without.
        Ok(self.window.open_popup(anchor, width, height).is_ok())
    }
    fn close_popup(&mut self) -> Result<(), BackendError> {
        self.window.close_popup().map_err(disconnected)
    }
    fn popup_can_present(&self) -> bool {
        self.window.popup_can_present()
    }
    fn present_popup(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        self.window
            .present_popup(pixels, width, damage)
            .map_err(disconnected)
    }
    fn set_cursor(&mut self, cursor: Cursor) -> Result<(), BackendError> {
        self.window.set_cursor(cursor).map_err(disconnected)
    }
    fn set_popup_cursor(&mut self, cursor: Cursor) -> Result<(), BackendError> {
        self.window.set_popup_cursor(cursor).map_err(disconnected)
    }
    fn set_title_mask(&mut self, title: &str, width: u32, height: u32, mask: &[u8]) -> Result<(), BackendError> {
        self.window
            .set_title_mask(title, width, height, mask)
            .map_err(disconnected)
    }
    fn set_direction(&mut self, rtl: bool) -> Result<(), BackendError> {
        self.window.set_direction(rtl).map_err(disconnected)
    }
    fn take_initial_title(&mut self) -> Option<String> {
        self.title.take()
    }
    fn set_text_state(&mut self, state: TextState) -> Result<(), BackendError> {
        // A window server this far behind misses a caret move rather than ending the program.
        match self.window.set_text_state(state) {
            Err(Error::ShouldWait) => Ok(()),
            result => result.map_err(disconnected),
        }
    }
}

/// The user's language preferences from the bootstrap: `locale`, BCP 47 tags separated by commas.
/// English when there are none. Passed explicitly, as the native API has no environment.
pub fn preferences(bootstrap: &Bootstrap) -> Vec<String> {
    if let Some(size @ 13..=21) = bootstrap.value_u64("text-size") {
        set_appearance(Appearance { text_size: size as u8, strong_focus: bootstrap.value("strong-focus") == Some("1") });
    }
    match bootstrap.value("locale") {
        Some(list) => list
            .split(',')
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect(),
        None => alloc::vec![String::from("en")],
    }
}
