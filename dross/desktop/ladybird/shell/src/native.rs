use super::*;
use dross_rt::{Error, Handle, sys};
use oscar_browser_shell::{chrome::Command, window::BrowserWindow};
use oscar_desktop::protocol::Message;
use oscar_desktop_native::window::Event as WindowEvent;
use oscar_browser_shell::page_control::{Answer, PageControl, Prompt};

struct DialogRequest { id: u64, origin: String, prompt: Prompt, clipboard_index: Option<u32> }
struct Dialog { id: u64, control: PageControl, clipboard_index: Option<u32> }

pub struct Bridge {
    shell: Shell,
    window: BrowserWindow,
    delivered: Option<OwnedEvent>,
    in_flight: Option<(u64, u64)>,
    late_frame_reads: usize,
    submitted_frames: u64,
    acknowledged_frames: u64,
    page_frames: u64,
    opened_at: u64,
    first_submission: u64,
    last_acknowledgement: u64,
    clipboard_pending: Option<(u64, bool, u64)>,
    clipboard_poisoned: bool,
    font: Arc<[u8]>,
    dialog: Option<Dialog>,
    menu_answer: Option<OwnedEvent>,
    dialogs: VecDeque<DialogRequest>,
    picker: Option<oscar_file_chooser::client::Picker>,
    picking: Option<(u64, bool)>,
    picked: Option<(u64, dross_rt::owned::OwnedHandle)>,
    page_clipboard: Option<(u64, u64, bool, u64)>,
    page_cursor: oscar_desktop::protocol::Cursor,
    page_pointer: bool,
    page_text: oscar_desktop::protocol::TextState,
}
impl Bridge {
    fn has_dialog(&self, id: u64) -> bool {
        self.dialog.as_ref().is_some_and(|dialog| dialog.id == id)
            || self.menu_answer.as_ref().is_some_and(|answer| answer.event.tab == id)
            || self.dialogs.iter().any(|dialog| dialog.id == id)
            || self.picking.is_some_and(|(request, _)| request == id)
            || self.picked.as_ref().is_some_and(|(request, _)| *request == id)
    }
    fn pump_dialog(&mut self) -> Result<(), i32> {
        if let (Some((id, cancelled)), Some(picker)) = (self.picking, &mut self.picker) {
            if cancelled { let _ = picker.cancel(); }
            if let Some(answer) = picker.answer(0) {
                self.picking = None;
                if !cancelled {
                    let mut event = OwnedEvent::new(31, id);
                    if let Ok(oscar_file_chooser::client::Picked::File { name, file }) = answer {
                        event.event.flags = 1;
                        event.text = name;
                        self.picked = Some((id, file));
                    }
                    self.shell.enqueue(event)?;
                }
            }
        }
        if self.dialog.is_none() && self.menu_answer.is_none() {
            if let Some(request) = self.dialogs.pop_front() {
                let channel = self.window.modal_connection().map_err(|_| PLATFORM)?;
                let control = PageControl::open(channel, &request.origin, &request.prompt, &[self.font.clone()]).map_err(|_| PLATFORM)?;
                self.shell.enqueue(OwnedEvent::new(35, request.id))?;
                self.dialog = Some(Dialog { id: request.id, control, clipboard_index: request.clipboard_index });
            }
        }
        let answer = match &mut self.dialog {
            Some(dialog) => dialog.control.pump().map_err(|_| PLATFORM)?,
            None => None,
        };
        if let Some(answer) = answer {
            let mut dialog = self.dialog.take().unwrap();
            let mut event = OwnedEvent::new(30, dialog.id);
            let mut menu = false;
            match answer {
                Answer::Confirm(value) => { event.event.flags = 1; event.text = value.unwrap_or_default(); }
                Answer::Color([r, g, b]) => { event.event.kind = 32; event.event.flags = 1; event.event.code = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b); }
                Answer::Select(selected) => { event.event.kind = 33; if let Some(id) = selected.first() { event.event.flags = 1; event.event.code = *id as u32; } }
                Answer::Menu(index) => {
                    event.event.kind = 33; event.event.flags = 1; event.event.code = index as u32; menu = true;
                    if dialog.clipboard_index == Some(index as u32) {
                        if let Some(text) = dialog.control.selected_action_clipboard().map_err(|_| PLATFORM)? {
                            event.event.flags |= 2;
                            event.text = text;
                        }
                    }
                }
                Answer::Dismiss => {}
                _ => return Err(PLATFORM),
            }
            // Copy/paste and another picker require the parent's actual native
            // focus. Closing the modal restores it asynchronously in windowd.
            if menu { self.menu_answer = Some(event); } else { self.shell.enqueue(event)?; }
        }
        Ok(())
    }
    fn apply(&mut self, mut effects: Effects) -> Result<(), i32> {
        self.shell.effects(&mut effects)?;
        for command in effects.commands {
            match command {
                Command::ClipboardRead => {
                    if self.clipboard_pending.is_some() || self.page_clipboard.is_some() || self.clipboard_poisoned {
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
                Command::Cursor(cursor) => self.window.set_cursor(if self.page_pointer { self.page_cursor } else { cursor }).map_err(|_| PLATFORM)?,
                Command::ShowInputPanel(visible) => self
                    .window
                    .send_message(Message::PanelVisible(visible))
                    .map_err(|_| PLATFORM)?,
                Command::PageFocus(true) => self.window.set_text_state(self.shell.chrome.page_text_state(self.page_text)).map_err(|_| PLATFORM)?,
                Command::PageFocus(false) => {}
            }
        }
        Ok(())
    }
    fn event(&mut self, event: Event) -> Result<(), i32> {
        if let Event::Input(Input::Pointer { x, y, .. }) = &event {
            self.page_pointer = self.shell.chrome.viewport().contains(*x, *y);
        }
        let effects = self.shell.input(event, sys::clock())?;
        self.apply(effects)
    }
    fn flush(&mut self) -> Result<(), i32> {
        if let Some((generation, _)) = self.in_flight {
            if self.window.can_present() {
                // Window only clears its in-flight bit for the matching
                // FrameDone serial; resize or an unrelated message cannot count.
                self.acknowledged_frames += 1;
                self.last_acknowledgement = sys::clock();
                self.in_flight = None;
                self.late_frame_reads = 0;
                let mut done = OwnedEvent::new(3, 0);
                done.event.generation = generation;
                self.shell.enqueue(done)?;
            }
        }
        if self.shell.redraw && self.window.can_present() {
            self.shell.compose().inspect_err(|code| println!("Ladybird window: compose failed {code}"))?;
            if self
                .window
                .present_xrgb(self.shell.width, self.shell.height, &self.shell.pixels)
                .map_err(|error| { println!("Ladybird window: present failed {error:?}"); PLATFORM })?
            {
                self.shell.redraw = false;
                let now = sys::clock();
                self.submitted_frames += 1;
                if self.first_submission == 0 { self.first_submission = now; }
                self.in_flight = Some((self.shell.generation, now));
                self.late_frame_reads = 0;
            }
        }
        Ok(())
    }
    fn check_frame_deadline(&self) -> Result<(), i32> {
        if let Some((generation, start)) = self.in_flight {
            let elapsed = sys::clock().saturating_sub(start);
            if elapsed > 3_000_000_000 {
                println!("Ladybird window: frame acknowledgement deadline, generation {generation}, elapsed {elapsed} ns");
                return Err(PLATFORM);
            }
        }
        Ok(())
    }
    fn poll(&mut self, timeout_ms: u32) -> Result<Option<EngineEvent>, i32> {
        let deadline = sys::after_ms(u64::from(timeout_ms.min(1000)));
        loop {
            self.pump_dialog().inspect_err(|code| println!("Ladybird window: dialog poll failed {code}"))?;
            if self.page_clipboard.is_some_and(|(_, _, _, until)| sys::clock() >= until) {
                let (id, _, _, _) = self.page_clipboard.take().unwrap();
                self.clipboard_poisoned = true;
                self.shell.enqueue(OwnedEvent::new(34, id))?;
            }
            if self
                .clipboard_pending
                .is_some_and(|(_, _, until)| sys::clock() >= until)
            {
                self.clipboard_pending = None;
                self.clipboard_poisoned = true;
                self.event(Event::Clipboard(Err("Clipboard unavailable")))?;
            }
            let effects = self.shell.chrome.tick(sys::clock()).map_err(|error| { println!("Ladybird window: chrome tick failed {error:?}"); PLATFORM })?;
            self.apply(effects).inspect_err(|code| println!("Ladybird window: tick effects failed {code}"))?;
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
            let received = self.window.poll(wake);
            if received.is_ok() && !self.window.can_present()
                && self.in_flight.is_some_and(|(_, start)| sys::clock().saturating_sub(start) > 3_000_000_000)
            {
                // Every ACK already delivered when the deadline was observed
                // fits within one kernel queue. Continuous input must not keep
                // a server that never acknowledges alive indefinitely.
                self.late_frame_reads += 1;
                if self.late_frame_reads >= dross_rt::abi::CHANNEL_DEPTH {
                    self.check_frame_deadline()?;
                }
            }
            match received {
                Err(Error::TimedOut | Error::ShouldWait) => {
                    // Engine work can delay polling while FrameDone is already
                    // queued. Judge the deadline only after all earlier Oscar
                    // messages have been routed, never before reading its ACK.
                    // Regression: results/ladybird/full-native/shell-queued-ack-before.
                    self.check_frame_deadline()?;
                    return Ok(None);
                },
                Err(error) => { println!("Ladybird window: receive failed {error:?}"); return Err(PLATFORM); }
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
                        if let Some((_, _, valid, _)) = &mut self.page_clipboard { *valid = false; }
                    }
                    self.event(Event::Focus(focused))?;
                    if focused { if let Some(answer) = self.menu_answer.take() { self.shell.enqueue(answer)?; } }
                }
                Ok(Some(WindowEvent::Input(input @ Input::Key { logical, state, mods, .. }))) => {
                    self.shell.flush_text_key()?;
                    if let Some((kind, code, flags)) = browser_command(logical, mods) {
                        // Consume both edges; only zoom repeats while held.
                        if state == KeyState::Press || (kind == 38 && state == KeyState::Repeat) {
                            let mut event = OwnedEvent::new(kind, self.shell.chrome.active().map_or(0, |id| id.0));
                            event.event.code = code;
                            event.event.flags = flags;
                            self.shell.enqueue(event)?;
                        }
                    } else { self.event(Event::Input(input))?; }
                }
                Ok(Some(WindowEvent::Input(input))) => self.event(Event::Input(input))?,
                Ok(Some(WindowEvent::Text(text))) => self.event(Event::Text(text))?,
                Ok(Some(WindowEvent::Preedit(preedit))) => self.event(Event::Preedit(preedit))?,
                Ok(Some(WindowEvent::TextEdit(edit))) => self.event(Event::TextEdit(edit))?,
                Ok(Some(WindowEvent::Clipboard(text))) => {
                    if let Some((id, tab, valid, _)) = self.page_clipboard.take() {
                        let mut event = OwnedEvent::new(34, id);
                        if valid && self.shell.chrome.active() == Some(TabId(tab)) && self.shell.chrome.page_focused() {
                            event.event.flags = 1;
                            event.text = text;
                        }
                        self.shell.enqueue(event)?;
                    } else if let Some((tab, true, _)) = self.clipboard_pending.take() {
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
        late_frame_reads: 0,
        submitted_frames: 0,
        acknowledged_frames: 0,
        page_frames: 0,
        opened_at: sys::clock(),
        first_submission: 0,
        last_acknowledgement: 0,
        clipboard_pending: None,
        clipboard_poisoned: false,
        font: Arc::from(unsafe { bytes(font) }.unwrap()),
        dialog: None,
        menu_answer: None,
        dialogs: VecDeque::new(),
        picker: None,
        picking: None,
        picked: None,
        page_clipboard: None,
        page_cursor: Default::default(),
        page_pointer: false,
        page_text: Default::default(),
    };
    if value.window.set_title("Ladybird").is_err() || value.apply(effects).is_err() {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(value))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_destroy(bridge: *mut Bridge) {
    if !bridge.is_null() {
        let bridge = unsafe { Box::from_raw(bridge) };
        println!("ladybird-presentation: submitted={} acknowledged={} page-frames={} elapsed-ns={} first-submit-ns={} last-ack-ns={} pending={}",
            bridge.submitted_frames, bridge.acknowledged_frames, bridge.page_frames,
            sys::clock().saturating_sub(bridge.opened_at), bridge.first_submission,
            bridge.last_acknowledgement, u8::from(bridge.in_flight.is_some()));
        drop(bridge);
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
            if let Some((_, _, valid, _)) = &mut bridge.page_clipboard { *valid = false; }
            let effects = bridge
                .shell
                .resize(bridge.shell.width, bridge.shell.height)?;
            bridge.apply(effects)?;
        }
        bridge
            .window
            .set_title(&window_title(&values.iter().find(|tab| tab.id.0 == active).unwrap().title))
            .map_err(|_| PLATFORM)
    })())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_invalidate_page(bridge: *mut Bridge) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else {
        return INVALID;
    };
    status((|| {
        if let Some((_, _, valid, _)) = &mut bridge.page_clipboard { *valid = false; }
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
        bridge.page_frames += 1;
        bridge.flush()
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_dialog(
    bridge: *mut Bridge, id: u64, kind: u32, origin: Bytes, message: Bytes, value: Bytes,
) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || origin.len > 65536 || message.len > 65536 || value.len > 65536
            || bridge.has_dialog(id) { return Err(INVALID); }
        if bridge.dialogs.len() >= 32 { return Err(OVERFLOW); }
        let message = unsafe { string(message)? };
        let prompt = match kind {
            1 => Prompt::Alert { message },
            2 => Prompt::Confirm { message },
            3 => Prompt::Prompt { message, value: unsafe { string(value)? } },
            _ => return Err(INVALID),
        };
        bridge.dialogs.push_back(DialogRequest { id, origin: unsafe { string(origin)? }, prompt, clipboard_index: None });
        bridge.pump_dialog()
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_cancel_dialog(bridge: *mut Bridge, id: u64) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    if bridge.dialog.as_ref().is_some_and(|dialog| dialog.id == id) { bridge.dialog = None; }
    if bridge.menu_answer.as_ref().is_some_and(|answer| answer.event.tab == id) { bridge.menu_answer = None; }
    bridge.dialogs.retain(|dialog| dialog.id != id);
    if let Some((request, cancelled)) = &mut bridge.picking { if *request == id { *cancelled = true; } }
    if bridge.picked.as_ref().is_some_and(|(request, _)| *request == id) { bridge.picked = None; }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_answer_dialog(bridge: *mut Bridge, id: u64, accepted: bool) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        let answer = if let Some(dialog) = bridge.dialog.as_ref().filter(|dialog| dialog.id == id) {
            let answer = dialog.control.accept_dialog().ok_or(INVALID)?;
            bridge.dialog = None;
            answer
        } else if let Some(index) = bridge.dialogs.iter().position(|dialog| dialog.id == id) {
            let value = match &bridge.dialogs[index].prompt {
                Prompt::Alert { .. } | Prompt::Confirm { .. } => None,
                Prompt::Prompt { value, .. } => Some(value.clone()),
                _ => return Err(INVALID),
            };
            bridge.dialogs.remove(index);
            Answer::Confirm(value)
        } else { return Err(INVALID); };
        let mut event = OwnedEvent::new(30, id);
        if accepted {
            event.event.flags = 1;
            if let Answer::Confirm(value) = answer { event.text = value.unwrap_or_default(); }
        }
        bridge.shell.enqueue(event)
    })())
}

/// Consumes the delegated picker channel, including on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_set_picker(bridge: *mut Bridge, channel: u32) -> i32 {
    let channel = unsafe { dross_rt::owned::OwnedHandle::from_raw(Handle(channel)) };
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    if bridge.picker.is_some() { return INVALID; }
    bridge.picker = Some(oscar_file_chooser::client::Picker::new(channel));
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_pick_file(bridge: *mut Bridge, id: u64, extensions: *const Bytes, count: usize) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || count > 128 || count != 0 && extensions.is_null() || bridge.picking.is_some() || bridge.picked.is_some() || bridge.has_dialog(id) { return Err(INVALID); }
        let mut filters = Vec::new();
        if count != 0 { for extension in unsafe { std::slice::from_raw_parts(extensions, count) } {
            if extension.len > 128 { return Err(INVALID); }
            filters.push(unsafe { string(*extension)? }.trim_start_matches('.').to_ascii_lowercase());
        } }
        if filters.len() > oscar_file_chooser::MAX_EXTENSIONS || filters.iter().any(|value| value.is_empty() || value.len() > 16 || !value.bytes().all(|c| c.is_ascii_alphanumeric())) { filters.clear(); }
        let filters = filters.iter().map(String::as_str).collect::<Vec<_>>();
        let picker = bridge.picker.as_mut().ok_or(INVALID)?;
        let channel = bridge.window.modal_connection().map_err(|_| PLATFORM)?;
        picker.send(None, &filters, channel).map_err(|_| PLATFORM)?;
        bridge.picking = Some((id, false));
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_save_file(bridge: *mut Bridge, id: u64, name: Bytes) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || name.len > oscar_file_chooser::MAX_NAME || bridge.picking.is_some() || bridge.picked.is_some() || bridge.has_dialog(id) { return Err(INVALID); }
        let name = unsafe { string(name)? };
        if name.is_empty() || name == "." || name == ".." || name.chars().any(|c| c == '/' || c == '\\' || c.is_control()) { return Err(INVALID); }
        let picker = bridge.picker.as_mut().ok_or(INVALID)?;
        let channel = bridge.window.modal_connection().map_err(|_| PLATFORM)?;
        picker.send(Some(&name), &[], channel).map_err(|_| PLATFORM)?;
        bridge.picking = Some((id, false));
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_take_picked(bridge: *mut Bridge, id: u64) -> i64 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return i64::from(INVALID); };
    if !bridge.picked.as_ref().is_some_and(|(request, _)| *request == id) { return i64::from(INVALID); }
    i64::from(bridge.picked.take().unwrap().1.into_raw().0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_read_clipboard(bridge: *mut Bridge, id: u64) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || !bridge.shell.chrome.page_focused() || bridge.page_clipboard.is_some() || bridge.clipboard_pending.is_some() || bridge.clipboard_poisoned { return Err(INVALID); }
        bridge.window.request_clipboard().map_err(|_| PLATFORM)?;
        bridge.page_clipboard = Some((id, bridge.shell.chrome.active().map_or(0, |id| id.0), true, sys::after_ms(3000)));
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_write_clipboard(bridge: *mut Bridge, text: Bytes) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if text.len > 1024 * 1024 { return Err(INVALID); }
        bridge.window.set_clipboard(&unsafe { string(text)? }).map_err(|_| PLATFORM)
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_cursor(bridge: *mut Bridge, cursor: u32) -> i32 {
    use oscar_desktop::protocol::Cursor;
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    bridge.page_cursor = match cursor { 0 => Cursor::Arrow, 1 => Cursor::IBeam, 2 => Cursor::Hand, 3 => Cursor::ResizeHorizontal, 4 => Cursor::ResizeVertical, _ => return INVALID };
    if bridge.page_pointer { status(bridge.window.set_cursor(bridge.page_cursor).map_err(|_| PLATFORM)) } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_text_state(bridge: *mut Bridge, enabled: u32, x: i32, y: i32, width: u32, height: u32) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    bridge.page_text = oscar_desktop::protocol::TextState { enabled: enabled != 0, content_type: Default::default(), caret_rect: oscar_desktop::canvas::Rect { x, y, w: width, h: height } };
    if bridge.shell.chrome.page_focused() { status(bridge.window.set_text_state(bridge.shell.chrome.page_text_state(bridge.page_text)).map_err(|_| PLATFORM)) } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_prompt_text(bridge: *mut Bridge, id: u64, value: Bytes) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if value.len > 65536 { return Err(INVALID); }
        let value = unsafe { string(value)? };
        if let Some(dialog) = bridge.dialog.as_mut().filter(|dialog| dialog.id == id) {
            return dialog.control.set_prompt_text(&value).then_some(()).ok_or(INVALID);
        }
        for dialog in &mut bridge.dialogs {
            if dialog.id == id {
                if let Prompt::Prompt { value: current, .. } = &mut dialog.prompt { *current = value; return Ok(()); }
                return Err(INVALID);
            }
        }
        Err(INVALID)
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_color(bridge: *mut Bridge, id: u64, origin: Bytes, rgb: u32) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || origin.len > 65536 || bridge.has_dialog(id) { return Err(INVALID); }
        if bridge.dialogs.len() >= 32 { return Err(OVERFLOW); }
        bridge.dialogs.push_back(DialogRequest { id, origin: unsafe { string(origin)? }, prompt: Prompt::Color { current: Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]) }, clipboard_index: None });
        bridge.pump_dialog()
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_select(bridge: *mut Bridge, id: u64, origin: Bytes, choices: *const EngineChoice, count: usize) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || origin.len > 65536 || count > 4096 || count != 0 && choices.is_null() || bridge.has_dialog(id) { return Err(INVALID); }
        if bridge.dialogs.len() >= 32 { return Err(OVERFLOW); }
        let mut values = Vec::new();
        let mut selected = Vec::new();
        let mut total = 0usize;
        if count != 0 { for choice in unsafe { std::slice::from_raw_parts(choices, count) } {
            total = total.checked_add(choice.label.len).and_then(|n| n.checked_add(choice.group.len)).ok_or(INVALID)?;
            if total > 1024 * 1024 { return Err(INVALID); }
            values.push(oscar_browser_shell::page_control::Choice { id: choice.id as usize,
                label: unsafe { string(choice.label)? }, group: if choice.group.len == 0 { None } else { Some(unsafe { string(choice.group)? }) }, disabled: choice.flags & 2 != 0 });
            if choice.flags & 1 != 0 { selected.push(choice.id as usize); }
        } }
        bridge.dialogs.push_back(DialogRequest { id, origin: unsafe { string(origin)? }, prompt: Prompt::Select { choices: values, selected, multiple: false }, clipboard_index: None });
        bridge.pump_dialog()
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_ladybird_menu(bridge: *mut Bridge, id: u64, title: Bytes, labels: *const Bytes, count: usize, clipboard_index: u32) -> i32 {
    let Some(bridge) = (unsafe { bridge.as_mut() }) else { return INVALID; };
    status((|| {
        if id == 0 || title.len > 65536 || count == 0 || count > 4096 || labels.is_null() || bridge.has_dialog(id) { return Err(INVALID); }
        if clipboard_index != u32::MAX && clipboard_index as usize >= count { return Err(INVALID); }
        if bridge.dialogs.len() >= 32 { return Err(OVERFLOW); }
        let mut items = Vec::new();
        let mut total = 0usize;
        for label in unsafe { std::slice::from_raw_parts(labels, count) } {
            total = total.checked_add(label.len).ok_or(INVALID)?;
            if total > 1024 * 1024 { return Err(INVALID); }
            items.push(if label.len == 0 { None } else { Some((unsafe { string(*label)? }, true)) });
        }
        bridge.dialogs.push_back(DialogRequest { id, origin: unsafe { string(title)? }, prompt: Prompt::Menu { items }, clipboard_index: (clipboard_index != u32::MAX).then_some(clipboard_index) });
        bridge.pump_dialog()
    })())
}
