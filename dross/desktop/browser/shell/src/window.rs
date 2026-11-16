use dross_rt::{Error, Handle};
use oscar_desktop::protocol::{Cursor, Message, TextState};
use oscar_desktop_native::window::{Event, Window};

use crate::pixels::{RowOrder, rgba_to_xrgb};

/// Owns Oscar's shared pixels. Only Window's matching FrameDone permits reuse.
pub struct BrowserWindow {
    window: Window,
    pixels: Vec<u32>,
}

impl BrowserWindow {
    pub fn open(channel: Handle, width: u32, height: u32) -> Result<Self, Error> {
        let mut window = Window::open(channel, width, height, "Browser")?;
        window.set_resizable(crate::chrome::MIN_WIDTH, crate::chrome::MIN_HEIGHT)?;
        Ok(Self {
            window,
            pixels: Vec::new(),
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.window.dimensions()
    }

    pub fn can_present(&self) -> bool {
        self.window.can_present()
    }

    pub fn set_title(&self, title: &str) -> Result<(), Error> {
        self.window.send_message(Message::SetTitle(title.into()))
    }

    pub fn set_cursor(&mut self, cursor: Cursor) -> Result<(), Error> {
        self.window.set_cursor(cursor)
    }

    pub fn set_text_state(&mut self, state: TextState) -> Result<(), Error> {
        self.window.set_text_state(state)
    }

    pub fn set_clipboard(&mut self, text: &str) -> Result<(), Error> {
        self.window.set_clipboard(text)
    }

    pub fn request_clipboard(&mut self) -> Result<(), Error> {
        self.window.request_clipboard()
    }

    /// A connection to the window server for a window modal over this one: a page's control (page_control.rs).
    pub fn modal_connection(&self) -> Result<Handle, Error> {
        self.window.child_connection(true, true)
    }

    pub fn send_message(&mut self, message: Message) -> Result<(), Error> {
        self.window.send_message(message)
    }

    /// Publish a complete owned chrome/page composition after FrameDone.
    pub fn present_xrgb(&mut self, width: u32, height: u32, pixels: &[u32]) -> Result<bool, Error> {
        if !self.can_present() || self.dimensions() != (width, height) {
            return Ok(false);
        }
        if width.checked_mul(height).map(|n| n as usize) != Some(pixels.len()) {
            return Err(Error::InvalidArgs);
        }
        self.window.present(pixels)?;
        Ok(true)
    }

    /// False means the window changed size or still owns the last submitted frame.
    /// Keep the redraw pending and retry after servicing Oscar events.
    pub fn present_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<bool, Error> {
        if !self.can_present() || self.dimensions() != (width, height) {
            return Ok(false);
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .ok_or(Error::InvalidArgs)?;
        self.pixels.resize(len, 0);
        rgba_to_xrgb(
            rgba,
            width as usize,
            height as usize,
            width as usize * 4,
            RowOrder::TopDown,
            &mut self.pixels,
        )
        .map_err(|_| Error::InvalidArgs)?;
        self.window.present(&self.pixels)?;
        Ok(true)
    }

    pub fn poll(&mut self, deadline: u64) -> Result<Option<Event>, Error> {
        self.window.poll(deadline)
    }
}
