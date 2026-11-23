use super::*;
use dross_rt::{Error, Handle, sys};
use oscar_browser_shell::{chrome::Command, window::BrowserWindow};
use oscar_desktop::protocol::Message;
use oscar_desktop_native::window::Event as WindowEvent;

pub struct Bridge {
    shell: Shell,
    window: BrowserWindow,
    delivered: Option<OwnedEvent>,
    in_flight: Option<(u64, u64)>,
    clipboard_pending: Option<(u64, bool, u64)>,
    clipboard_poisoned: bool,
}
impl Bridge {
    fn apply(&mut self, mut effects: Effects) -> Result<(), i32> {
        self.shell.effects(&mut effects)?;
        for command in effects.commands {
            match command {
                Command::ClipboardRead => {
                    if self.clipboard_pending.is_some() || self.clipboard_poisoned {
                        if let Some((_, valid, _)) = &mut self.clipboard_pending {
                            *valid = false;
                        }
                        self.event(Event::Clipboard(Err("Clipboard unavailable")))?;
                        continue;
                    }
                    self.window.request_clipboard().map_err(|_| PLATFORM)?;
                    self.clipboard_pending = Some((
                        self.shell.chrome.active().map_or(0, |id| id.0),
                        true,
                        sys::after_ms(3000),
                    ));
                }
                Command::ClipboardWrite(text) => {
                    self.window.set_clipboard(&text).map_err(|_| PLATFORM)?
                }
                Command::TextState(state) => {
                    self.window.set_text_state(state).map_err(|_| PLATFORM)?
                }
                Command::TextInput(state) => self
                    .window
                    .send_message(Message::EditorState(state))
                    .map_err(|_| PLATFORM)?,
                Command::TextReply(reply) => self
                    .window
                    .send_message(Message::TextReply(reply))
                    .map_err(|_| PLATFORM)?,
                Command::Cursor(cursor) => self.window.set_cursor(cursor).map_err(|_| PLATFORM)?,
                Command::ShowInputPanel(visible) => self
                    .window
                    .send_message(Message::PanelVisible(visible))
                    .map_err(|_| PLATFORM)?,
                Command::PageFocus(_) => {}
            }
        }
        Ok(())
    }
    fn event(&mut self, event: Event) -> Result<(), i32> {
        let effects = self
            .shell
            .chrome
            .event(event, sys::clock())
            .map_err(|_| PLATFORM)?;
        self.apply(effects)
    }
    fn flush(&mut self) -> Result<(), i32> {
        if let Some((generation, start)) = self.in_flight {
            if self.window.can_present() {
                let mut done = OwnedEvent::new(3, 0);
                done.event.generation = generation;
                self.shell.enqueue(done)?;
                self.in_flight = None;
            } else if sys::clock().saturating_sub(start) > 3_000_000_000 {
                return Err(PLATFORM);
            }
        }
        if self.shell.redraw && self.window.can_present() {
            self.shell.compose()?;
            if self
                .window
                .present_xrgb(self.shell.width, self.shell.height, &self.shell.pixels)
                .map_err(|_| PLATFORM)?
            {
                self.shell.redraw = false;
                self.in_flight = Some((self.shell.generation, sys::clock()));
            }
        }
        Ok(())
    }
    fn poll(&mut self, timeout_ms: u32) -> Result<Option<EngineEvent>, i32> {
        let deadline = sys::after_ms(u64::from(timeout_ms.min(1000)));
        loop {
            if self
                .clipboard_pending
                .is_some_and(|(_, _, until)| sys::clock() >= until)
            {
                self.clipboard_pending = None;
                self.clipboard_poisoned = true;
                self.event(Event::Clipboard(Err("Clipboard unavailable")))?;
            }
            let effects = self.shell.chrome.tick(sys::clock()).map_err(|_| PLATFORM)?;
            self.apply(effects)?;
            self.flush()?;
            self.delivered = self.shell.events.pop_front();
            if let Some(value) = self.delivered.as_mut() {
                value.event.text = Bytes {
                    data: value.text.as_ptr(),
                    len: value.text.len(),
                };
                return Ok(Some(value.event));
            }
            let wake = deadline.min(self.shell.chrome.next_timer().unwrap_or(deadline));
            match self.window.poll(wake) {
                Err(Error::TimedOut | Error::ShouldWait) => return Ok(None),
                Err(_) => return Err(PLATFORM),
                Ok(None) => {}
                Ok(Some(WindowEvent::Close)) => self.shell.enqueue(OwnedEvent::new(2, 0))?,
                Ok(Some(
                    WindowEvent::Resized { width, height }
                    | WindowEvent::Adjusted { width, height, .. },
                )) => {
                    let effects = self.shell.resize(width, height)?;
                    self.apply(effects)?;
                }
                Ok(Some(WindowEvent::Focus(focused))) => {
                    if !focused {
                        if let Some((_, valid, _)) = &mut self.clipboard_pending {
                            *valid = false;
                        }
                    }
                    self.event(Event::Focus(focused))?;
                }
                Ok(Some(WindowEvent::Input(input))) => self.event(Event::Input(input))?,
                Ok(Some(WindowEvent::Text(text))) => self.event(Event::Text(text))?,
                Ok(Some(WindowEvent::Preedit(preedit))) => self.event(Event::Preedit(preedit))?,
                Ok(Some(WindowEvent::TextEdit(edit))) => self.event(Event::TextEdit(edit))?,
                Ok(Some(WindowEvent::Clipboard(text))) => {
                    if let Some((tab, true, _)) = self.clipboard_pending.take() {
                        if self.shell.chrome.active() == Some(TabId(tab)) {
                            self.event(Event::Clipboard(Ok(text)))?;
                        }
                    }
                }
                Ok(Some(_)) => {}
            }
            if sys::clock() >= deadline {
                self.flush()?;
                return Ok(None);
            }
        }
    }
}
unsafe fn bytes<'a>(value: Bytes) -> Result<&'a [u8], i32> {
    if value.len == 0 {
        return Ok(&[]);
    }
    if value.data.is_null() || value.len > isize::MAX as usize {
        return Err(INVALID);
    }
    Ok(unsafe { std::slice::from_raw_parts(value.data, value.len) })
}
unsafe fn string(value: Bytes) -> Result<String, i32> {
    std::str::from_utf8(unsafe { bytes(value)? })
        .map(str::to_owned)
        .map_err(|_| INVALID)
}
fn status(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or(0)
}

/// See the C header for ownership and pointer preconditions of every export.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_open(
    channel: u32,
    width: u32,
    height: u32,
    font: Bytes,
) -> *mut Bridge {
    let state = (|| {
        if font.len > 16 << 20 {
            return Err(INVALID);
        }
        Shell::new(unsafe { bytes(font)? }, width, height)
    })();
    let Ok((mut shell, mut effects)) = state else {
        let _ = sys::close(Handle(channel));
        return std::ptr::null_mut();
    };
    let Ok(window) = BrowserWindow::open(Handle(channel), width, height) else {
        return std::ptr::null_mut();
    };
    if window.dimensions() != (width, height) {
        let (granted_width, granted_height) = window.dimensions();
        shell.events.clear();
        shell.generation = 0;
        let Ok(granted) = shell.resize(granted_width, granted_height) else {
            return std::ptr::null_mut();
        };
        effects = granted;
    }
    let mut value = Bridge {
        shell,
        window,
        delivered: None,
        in_flight: None,
        clipboard_pending: None,
        clipboard_poisoned: false,
    };
    if value.window.set_title("Ladybird").is_err() || value.apply(effects).is_err() {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(value))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_destroy(bridge: *mut Bridge) {
    if !bridge.is_null() {
        drop(unsafe { Box::from_raw(bridge) });
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_poll(
    bridge: *mut Bridge,
    timeout_ms: u32,
    event: *mut EngineEvent,
) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else {
        return INVALID;
    };
    if event.is_null() {
        return INVALID;
    }
    match bridge.poll(timeout_ms) {
        Ok(Some(value)) => {
            unsafe { event.write(value) };
            1
        }
        Ok(None) => 0,
        Err(code) => code,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_tabs(
    bridge: *mut Bridge,
    tabs: *const EngineTab,
    len: usize,
    active: u64,
) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else {
        return INVALID;
    };
    status((|| {
        if tabs.is_null() || !(1..=128).contains(&len) {
            return Err(INVALID);
        }
        let mut values = Vec::new();
        for tab in unsafe { std::slice::from_raw_parts(tabs, len) } {
            if tab.id == 0
                || tab.title.len > 65536
                || tab.url.len > 65536
                || values.iter().any(|value: &Tab| value.id.0 == tab.id)
            {
                return Err(INVALID);
            }
            values.push(Tab {
                id: TabId(tab.id),
                title: unsafe { string(tab.title)? },
                url: unsafe { string(tab.url)? },
                can_go_back: tab.flags & 1 != 0,
                can_go_forward: tab.flags & 2 != 0,
                loading: tab.flags & 4 != 0,
            });
        }
        if !values.iter().any(|tab| tab.id.0 == active) {
            return Err(INVALID);
        }
        let changed = bridge.shell.chrome.active() != Some(TabId(active));
        let effects = bridge
            .shell
            .chrome
            .set_tabs(&values, TabId(active))
            .map_err(|_| PLATFORM)?;
        bridge.apply(effects)?;
        if changed {
            if let Some((_, valid, _)) = &mut bridge.clipboard_pending {
                *valid = false;
            }
            let effects = bridge
                .shell
                .resize(bridge.shell.width, bridge.shell.height)?;
            bridge.apply(effects)?;
        }
        bridge
            .window
            .set_title(&values.iter().find(|tab| tab.id.0 == active).unwrap().title)
            .map_err(|_| PLATFORM)
    })())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_invalidate_page(bridge: *mut Bridge) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else {
        return INVALID;
    };
    status((|| {
        let effects = bridge
            .shell
            .resize(bridge.shell.width, bridge.shell.height)?;
        bridge.apply(effects)
    })())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_frame(
    bridge: *mut Bridge,
    generation: u64,
    width: u32,
    height: u32,
    rgba: Bytes,
) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else {
        return INVALID;
    };
    status((|| {
        bridge
            .shell
            .frame(generation, width, height, unsafe { bytes(rgba)? })?;
        bridge.flush()
    })())
}
