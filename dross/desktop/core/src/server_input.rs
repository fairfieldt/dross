//! The compositor brokers one revocable text session. The input service never owns application focus.
use super::*;
use crate::input::{Purpose, TextState};
use crate::keyboard_geometry::KeyboardClass;
use crate::protocol::{TouchPhase, TouchPoint};
pub const PANEL_WINDOW: u32 = u32::MAX;
pub const NAV: u32 = 48;
pub(super) struct Panel {
    pub canvas: Canvas,
}
#[derive(Default)]
pub(super) struct TextSeat {
    pub client: Option<Client>,
    pub panel: Option<Panel>,
    pub visible: bool,
    pub active_height: u32,
    pub lock: super::phone_lock::Lock,
    pub mobile: bool,
    pub home: bool,
    pub session: u64,
    pub states: Vec<(u32, TextState)>,
    pub captured: bool,
    pub nav_down: Option<(i32, i32)>,
    pub nav_lifted_at: Option<u64>,
    pub touch_time: u64,
    // At the leading screen edge, defer the first press until its direction is known.
    pub edge_down: Option<(i32, i32)> ,
    pub last_sequence: u32,
    pub frames: Vec<(u32, Vec<TouchPoint>)>,
    pub contacts: Vec<(u32, u32)>,
    pub primary: Option<(u32, u32)>,
    pinch: Option<Pinch>,
    pub editing: super::edit_gestures::Editing,
    pub home_down: Option<(i32, i32)>,
    pub hidden: Vec<(u32, u64)>,
    pub apps: Vec<(Client, String)>,
    pub shell: super::home::Shell,
    /// A touch is being handled as the pointer.
    pub in_touch: bool,
    /// The pointer was last moved by a finger, so there is nothing to draw one at.
    pub pointer_hidden: bool,
}
impl TextSeat {
    pub(super) fn pinch_active(&self) -> bool {
        self.pinch.is_some()
    }
}
struct Pinch {
    device: u32,
    window: Option<u32>,
    contacts: [u32; 2],
    span: i64,
}
impl Server {
    /// Trusted bootstrap only; ordinary window connections cannot select an input service.
    pub fn set_input_service(&mut self, client: Client, mobile: bool) {
        self.text_seat.client = Some(client);
        self.text_seat.mobile = mobile;
        // The touch shell starts on Home; the first window to take focus leaves it.
        self.text_seat.home = mobile && self.focus.is_none();
        // Nor is a pointer drawn until something that has one moves it.
        self.text_seat.pointer_hidden = mobile;
    }
    pub fn keyboard_height(&self) -> u32 {
        self.keyboard_class().height(Purpose::Terminal)
    }
    fn keyboard_class(&self) -> KeyboardClass {
        KeyboardClass::for_screen(self.screen.width(), self.screen.height())
    }
    pub(super) fn bottom_strip(&self) -> u32 {
        if self.text_seat.mobile { self.keyboard_class().strip(self.text_seat.visible) } else { desktop::TASKBAR_H }
    }
    pub fn work_size(&self) -> (u32, u32) {
        let nav = self.bottom_strip();
        let panel = if self.text_seat.visible { self.text_seat.active_height } else { 0 };
        (
            self.screen.width() - BORDER * 2,
            self.screen
                .height()
                .saturating_sub(self.status_height() + nav + panel + TITLE_H + BORDER)
                .max(80),
        )
    }
    pub(super) fn panel_rect(&self) -> Rect {
        let h = self.text_seat.active_height;
        Rect::new(
            0,
            self.screen.height().saturating_sub(h + self.bottom_strip()) as i32,
            self.screen.width(),
            h,
        )
    }
    fn text_context(&self) -> Option<TextState> {
        if self.text_seat.lock.showing() || self.desktop.activities.overlay() { return None; }
        self.text_seat
            .states
            .iter()
            .find(|(id, _)| Some(*id) == self.focus)
            .map(|(_, s)| s.clone())
    }
    fn panel_delivery(&self, message: Message) -> Option<Delivery> {
        self.text_seat.client.map(|client| Delivery {
            client,
            packet: Packet::new(0, PANEL_WINDOW, message),
        })
    }
    fn send_context(&self, out: &mut Vec<Delivery>) {
        if self.text_seat.panel.is_some()
            && let Some(d) = self.panel_delivery(Message::InputContext {
                session: self.text_seat.session,
                state: self.text_context(),
            })
        {
            out.push(d)
        }
    }
    pub(super) fn resize_input_area(&mut self, out: &mut Vec<Delivery>) {
        if !self.text_seat.mobile && self.text_seat.panel.is_none() {
            return;
        }
        if let Some((_, state)) = self.text_seat.states.iter().find(|(id, _)| Some(*id) == self.focus) {
            self.text_seat.active_height = self.keyboard_class().height(state.options.purpose);
        }
        if self.text_seat.mobile {
            let size = self.work_size();
            let top = self.status_height() as i32;
            for w in &mut self.windows {
                // Tray panels already fit the work area when opened and keep their size when focus changes, as do the
                // system's windows, which stay in the middle.
                if w.popup || w.tray || w.system {
                    continue;
                }
                if w.pending.is_none() {
                    if w.parent.is_none() {
                        w.x = 0;
                        w.y = top;
                        w.request_size(size, out);
                    } else {
                        let target = (w.front.width().min(size.0), w.front.height().min(size.1));
                        w.x = w.x.clamp(0, (size.0 as i32 - target.0 as i32).max(0));
                        w.y = w.y.clamp(top, top + (size.1 as i32 - target.1 as i32).max(0));
                        w.request_size(target, out);
                    }
                }
            }
        }
        self.add_damage(self.screen.bounds());
    }
    pub(super) fn text_focus_changed(&mut self, out: &mut Vec<Delivery>) {
        self.text_seat.session = self.text_seat.session.wrapping_add(1).max(1);
        self.text_seat.last_sequence = 0;
        self.text_seat.captured = false;
        self.text_seat.contacts.clear();
        // A native popup suspends editing, but keeps the dock reservation. Resizing its parent here
        // would dismiss the menu it just opened. The keyboard receives None and cannot submit edits.
        let popup_keeps_panel = self.text_seat.visible
            && self
                .popup_index()
                .is_some_and(|i| self.windows[i].parent == self.focus);
        self.text_seat.visible = (popup_keeps_panel
            || self.text_context().is_some_and(|s| {
                !self
                    .text_seat
                    .hidden
                    .contains(&(self.focus.unwrap_or(0), s.widget))
            }))
            && self.text_seat.panel.is_some();
        self.send_context(out);
        self.resize_input_area(out);
    }
    pub(super) fn text_request(
        &mut self,
        client: Client,
        p: &Packet,
        out: &mut Vec<Delivery>,
    ) -> Result<bool, Fault> {
        match &p.message {
            Message::PanelVisible(show) => {
                if !self.owns_focus(client, p.window) {
                    return Err(Fault::Ownership);
                }
                self.panel_visibility(*show, out);
                Ok(true)
            }
            Message::EditorState(state) => {
                // A window can publish its first editor while the Lock Screen covers it. Keep that state
                // for its return; text_context still revokes access to it for the input service.
                if self.focus != Some(p.window) || !self.windows.iter().any(|w| w.id == p.window && w.owner == client) {
                    return Ok(true);
                }
                let previous = self.text_context().map(|s| (s.widget, s.options.purpose));
                self.text_seat.states.retain(|(id, _)| *id != p.window);
                if let Some(s) = state {
                    if !s.valid() {
                        return Err(Fault::Malformed);
                    }
                    self.text_seat.states.push((p.window, s.clone()))
                }
                if previous != state.as_ref().map(|s| (s.widget, s.options.purpose)) {
                    self.text_focus_changed(out);
                } else {
                    self.send_context(out)
                }
                Ok(true)
            }
            Message::TextReply(reply) => {
                if !self.owns_focus(client, p.window) || reply.session != self.text_seat.session {
                    return Ok(true);
                }
                if let Some(s) = &reply.state
                    && !s.valid()
                {
                    return Err(Fault::Malformed);
                }
                let previous = self.text_context().map(|s| (s.widget, s.options.purpose));
                self.text_seat.states.retain(|(id, _)| *id != p.window);
                if let Some(s) = &reply.state {
                    self.text_seat.states.push((p.window, s.clone()))
                }
                if previous != reply.state.as_ref().map(|s| (s.widget, s.options.purpose)) {
                    self.text_focus_changed(out)
                } else if let Some(d) = self.panel_delivery(Message::TextReply(reply.clone())) {
                    out.push(d)
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    pub(super) fn panel_request(
        &mut self,
        client: Client,
        p: Packet,
        out: &mut Vec<Delivery>,
    ) -> Result<(), Fault> {
        match p.message {
            Message::CreateShared { width, height, .. }
                if p.window == 0 && self.text_seat.panel.is_none() =>
            {
                if width != self.screen.width() || height != self.keyboard_height() {
                    return Err(Fault::Geometry);
                }
                self.text_seat.panel = Some(Panel {
                    canvas: Canvas::new(width, height)?,
                });
                out.push(Delivery {
                    client,
                    packet: Packet::new(
                        p.serial,
                        PANEL_WINDOW,
                        Message::CreatedShared { width, height },
                    ),
                });
                self.text_focus_changed(out);
                Ok(())
            }
            Message::TextEdit(edit) => {
                if edit.session != self.text_seat.session
                    || edit.sequence <= self.text_seat.last_sequence
                {
                    return Ok(());
                }
                let state = self.text_context();
                if state.as_ref().is_none_or(|s| s.widget != edit.widget) {
                    return Ok(());
                }
                self.text_seat.last_sequence = edit.sequence;
                if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
                    out.push(Self::delivery(w, 0, Message::TextEdit(edit)));
                }
                Ok(())
            }
            Message::PanelVisible(show) => {
                self.panel_visibility(show, out);
                Ok(())
            }
            Message::Close => {
                self.text_disconnect(client, out);
                Ok(())
            }
            _ => Err(Fault::Unknown),
        }
    }
    fn panel_visibility(&mut self, show: bool, out: &mut Vec<Delivery>) {
        if let Some(state) = self.text_context() {
            let token = (self.focus.unwrap_or(0), state.widget);
            self.text_seat.hidden.retain(|t| *t != token);
            if !show {
                if self.text_seat.hidden.len() == 128 {
                    self.text_seat.hidden.remove(0);
                }
                self.text_seat.hidden.push(token);
            }
        }
        self.text_seat.visible =
            show && self.text_context().is_some() && self.text_seat.panel.is_some();
        self.resize_input_area(out);
    }
    pub fn name_app(&mut self, client: Client, name: &str) {
        self.text_seat.apps.retain(|(c, _)| *c != client);
        if self.text_seat.apps.len() < MAX_WINDOWS {
            self.text_seat.apps.push((client, String::from(name)));
        }
    }
    pub fn activate_app(&mut self, name: &str) -> Option<Vec<Delivery>> {
        let index = self.windows.iter().rposition(|w| {
            self.text_seat
                .apps
                .iter()
                .any(|(c, n)| *c == w.owner && n == name)
        })?;
        let id = self.input_window(self.windows[index].id);
        self.raise(id);
        let mut out = Vec::new();
        self.set_focus(Some(id), &mut out);
        self.add_damage(self.screen.bounds());
        Some(out)
    }
    pub(super) fn panel_present(
        &mut self,
        window: u32,
        serial: u32,
        mut read: impl FnMut(usize, &mut [u32]),
    ) -> Result<Delivery, Fault> {
        if window != PANEL_WINDOW {
            return Err(Fault::Ownership);
        }
        let panel = self.text_seat.panel.as_mut().ok_or(Fault::Unknown)?;
        read(0, panel.canvas.pixels_mut());
        let area = self.panel_rect();
        if self.text_seat.visible {
            self.add_damage(area)
        }
        Ok(Delivery {
            client: self.text_seat.client.unwrap(),
            packet: Packet::new(serial, PANEL_WINDOW, Message::FrameDone),
        })
    }
    pub(super) fn text_disconnect(&mut self, client: Client, out: &mut Vec<Delivery>) {
        if self.text_seat.client == Some(client) {
            self.text_seat.panel = None;
            self.text_seat.client = None;
            self.add_damage(self.screen.bounds());
            self.text_seat.visible = false;
            self.resize_input_area(out);
        }
        self.text_seat.apps.retain(|(c, _)| *c != client);
        self.text_seat.states.retain(|(id, _)| {
            self.windows
                .iter()
                .any(|w| w.id == *id && w.owner != client)
        });
    }
    pub fn show_home(&mut self, out: &mut Vec<Delivery>) {
        self.dismiss_popup(out);
        self.text_seat.home = true;
        // Home opens where a person expects it: the first page of programs.
        self.text_seat.shell.page = 0;
        self.text_seat.shell.running_offset = 0;
        self.set_focus(None, out);
        self.add_damage(self.screen.bounds());
    }
    pub(super) fn panel_input(&mut self, input: Input, out: &mut Vec<Delivery>) -> bool {
        if let Input::Touch {
            device,
            id,
            x,
            y,
            phase,
            time,
        } = input
        {
            let token = (device, id);
            let captured = self.text_seat.contacts.contains(&token);
            if self.text_seat.visible
                && ((phase == TouchPhase::Down && self.panel_rect().contains(x, y)) || captured)
            {
                if phase == TouchPhase::Down && !captured {
                    self.text_seat.contacts.push(token)
                }
                if matches!(phase, TouchPhase::Up | TouchPhase::Cancel) {
                    self.text_seat.contacts.retain(|c| *c != token)
                }
                let r = self.panel_rect();
                if let Some(d) = self.panel_delivery(Message::Input(Input::Touch {
                    device,
                    id,
                    x: x - r.x,
                    y: y - r.y,
                    phase,
                    time,
                })) {
                    out.push(d)
                }
                return true;
            }
            return false;
        }
        let Input::Pointer { x, y, down } = input else {
            return false;
        };
        if self.text_seat.nav_down.is_none() && self.text_seat.home_down.is_none() && self.status_pointer(x, y, down, out) {
            return true;
        }
        if self.text_seat.mobile && down && !self.down && self.desktop.panel_wanted.is_some()
            && !self.windows.iter().any(|w| w.tray)
        {
            // The user has left the status bar before the requested panel was ready.
            self.desktop.panel_wanted = None;
        }
        if self.text_seat.mobile
            && (self.text_seat.nav_down.is_some() || (!self.down && self.text_seat.home_down.is_none() && !self.text_seat.captured && y >= self.screen.height() as i32 - self.bottom_strip() as i32))
        {
            if down {
                let &mut (_, sy) = self.text_seat.nav_down.get_or_insert((x, y));
                if sy - y > 24 && self.text_seat.in_touch {
                    self.text_seat.nav_lifted_at.get_or_insert(self.text_seat.touch_time);
                } else { self.text_seat.nav_lifted_at = None; }
            } else if let Some((sx, sy)) = self.text_seat.nav_down.take() {
                let lifted = self.text_seat.nav_lifted_at.take();
                let dx = x - sx;
                let dy = sy - y;
                if dx.abs() > 44 && dx.abs() > dy.abs() {
                    self.cycle_apps(dx < 0, 0, out);
                    self.finish_switch(true, out);
                } else if dy > 24 {
                    self.show_home(out);
                    self.text_seat.shell.running = lifted.is_some_and(|start| self.text_seat.touch_time.saturating_sub(start) >= 350_000_000);
                } else if self.text_seat.visible && self.keyboard_class() != KeyboardClass::Large {
                    if sx >= (self.screen.width() * 2 / 3) as i32 { self.panel_visibility(false, out); }
                } else if sx < (self.screen.width() / 4) as i32 {
                    self.show_home(out)
                } else if sx < (self.screen.width() * 3 / 4) as i32 {
                    self.launcher_wanted = true;
                } else {
                    self.panel_visibility(!self.text_seat.visible, out)
                }
            }
            return true;
        }
        if self.text_seat.mobile && self.text_seat.home {
            // A tray panel open over Home takes the presses that begin on it. One anywhere else closes it, as
            // taking its focus closes it on the desktop, and goes on to Home.
            let panel = self.windows.iter().find(|w| w.tray && w.parent.is_none()).map(|w| (w.id, w.frame()));
            // A press that begins now, rather than one already under way on Home or on the panel.
            let begins = down && !self.down && self.text_seat.home_down.is_none();
            match panel {
                Some((_, frame)) if self.down || (begins && frame.contains(x, y)) => {}
                _ => {
                    if let Some((id, _)) = panel
                        && begins
                        && self.focus == Some(id)
                    {
                        self.set_focus(None, out);
                    }
                    self.home_pointer(x, y, down, out);
                    return true;
                }
            }
        }
        if self.text_seat.primary.is_none()
            && self.text_seat.visible
            && (self.panel_rect().contains(x, y) || self.text_seat.captured)
        {
            self.pointer = (x, y);
            self.text_seat.captured = down;
            let r = self.panel_rect();
            if let Some(d) = self.panel_delivery(Message::Input(Input::Pointer {
                x: x - r.x,
                y: y - r.y,
                down,
            })) {
                out.push(d)
            }
            return true;
        }
        false
    }
    pub(super) fn touch_frame(&mut self, input: Input, out: &mut Vec<Delivery>) -> bool {
        let Input::TouchFrame {
            device,
            time,
            count,
            contacts,
            cancel,
        } = input
        else {
            return false;
        };
        let old = self
            .text_seat
            .frames
            .iter()
            .find(|(d, _)| *d == device)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        let next = &contacts[..count.min(16) as usize];
        self.text_seat.frames.retain(|(d, _)| *d != device);
        if !cancel && !next.is_empty() {
            self.text_seat.frames.push((device, next.to_vec()))
        }
        if self.pinch_frame(device,time,next,cancel,out) {
            return true;
        }
        for c in &old {
            if cancel || !next.iter().any(|n| n.id == c.id) {
                out.extend(self.input(Input::Touch {
                    device,
                    id: c.id,
                    x: c.x,
                    y: c.y,
                    phase: if cancel {
                        TouchPhase::Cancel
                    } else {
                        TouchPhase::Up
                    },
                    time,
                }));
            }
        }
        if !cancel {
            for c in next {
                if old.contains(c) {
                    continue;
                }
                out.extend(self.input(Input::Touch {
                    device,
                    id: c.id,
                    x: c.x,
                    y: c.y,
                    phase: if old.iter().any(|o| o.id == c.id) {
                        TouchPhase::Move
                    } else {
                        TouchPhase::Down
                    },
                    time,
                }));
            }
        }
        true
    }
    fn pinch_frame(
        &mut self,
        device: u32,
        time: u64,
        points: &[TouchPoint],
        cancel: bool,
        out: &mut Vec<Delivery>,
    ) -> bool {
        if self
            .text_seat
            .pinch
            .as_ref()
            .is_some_and(|p| p.device != device)
        {
            return false;
        }
        let active = self.text_seat.pinch.is_some();
        if points.is_empty() || cancel {
            self.text_seat.pinch = None;
            return active;
        }
        // Once recognised, neither the trailing finger nor later contacts can click through.
        let [a, b] = points else {
            if let Some(p) = &mut self.text_seat.pinch {
                p.window = None;
            }
            return active;
        };
        let mut ids = [a.id, b.id];
        ids.sort_unstable();
        let blocked = !self.text_seat.mobile
            || self.desktop.activities.overlay()
            || self.phone_locked()
            || self.text_seat.home
            || self.text_seat.visible
            || self.desktop.activities.draws()
            || self.popup_index().is_some()
            || !self.desktop.switcher.is_empty()
            || self.text_seat.nav_down.is_some()
            || self.text_seat.edge_down.is_some()
            || self.drag.is_some()
            || self.resize.is_some();
        let window = self
            .windows
            .iter()
            .rfind(|w| Some(w.id) == self.focus)
            .filter(|w| {
                !blocked
                    && self.pinch_clients.contains(&w.owner)
                    && self.input_window(w.id) == w.id
                    && points.iter().all(|p| w.content().contains(p.x, p.y))
            });
        let Some(w) = window else {
            if let Some(p) = &mut self.text_seat.pinch {
                p.window = None;
            }
            return active;
        };
        let content = w.content();
        let dx = i64::from(a.x) - i64::from(b.x);
        let dy = i64::from(a.y) - i64::from(b.y);
        let span = dx * dx + dy * dy;
        if let Some(p) = &mut self.text_seat.pinch {
            if p.window != Some(w.id) || p.contacts != ids {
                p.window = None;
                return true;
            }
            let delta = if span * 4 >= p.span * 9 {
                1
            } else if span * 9 <= p.span * 4 {
                -1
            } else {
                return true;
            };
            if p.span == span {
                return true;
            }
            p.span = span.max(16 * 16);
            out.push(Self::delivery(
                w,
                0,
                Message::Input(Input::Wheel {
                    x: (a.x + b.x) / 2 - content.x,
                    y: (a.y + b.y) / 2 - content.y,
                    delta,
                }),
            ));
            return true;
        }
        if span < 16 * 16
            || self.capture.is_some_and(|id| id != w.id)
            || self
                .text_seat
                .primary
                .is_some_and(|(dev, id)| dev != device || !ids.contains(&id))
        {
            return false;
        }
        if let Some((_, id)) = self.text_seat.primary {
            out.push(Self::delivery(
                w,
                0,
                Message::Input(Input::Touch {
                    device,
                    id,
                    x: 0,
                    y: 0,
                    phase: TouchPhase::Cancel,
                    time,
                }),
            ));
        }
        self.text_seat.pinch = Some(Pinch {
            device,
            window: Some(w.id),
            contacts: ids,
            span,
        });
        self.text_seat.primary = None;
        self.capture = None;
        self.down = false;
        true
    }
    pub(super) fn touch_pointer(&mut self, input: Input) -> Option<Vec<Delivery>> {
        let Input::Touch {
            device,
            id,
            x,
            y,
            phase,
            time
        } = input
        else {
            return None;
        };
        let token = (device, id);
        if phase == TouchPhase::Down && self.text_seat.primary.is_none() {
            self.text_seat.primary = Some(token)
        }
        if self.text_seat.primary != Some(token) {
            return Some(Vec::new());
        }
        if phase == TouchPhase::Cancel {
            let out = self
                .windows
                .iter()
                .find(|w| Some(w.id) == self.capture)
                .map(|w| Self::delivery(w, 0, Message::Input(input)))
                .into_iter()
                .collect();
            self.text_seat.primary = None;
            self.capture = None;
            self.drag = None;
            self.resize = None;
            self.down = false;
            self.text_seat.nav_down = None;
            self.text_seat.nav_lifted_at = None;
            self.text_seat.edge_down = None;
            self.text_seat.home_down = None;
            self.text_seat.shell.bar_start = None;
            return Some(out);
        }
        self.text_seat.touch_time = time;
        if phase == TouchPhase::Down && self.text_seat.mobile && !self.text_seat.home
            && (0..14).contains(&x) && y >= self.status_height() as i32
            && y < self.screen.height() as i32 - self.bottom_strip() as i32
            && self.focus.is_some()
        {
            self.text_seat.edge_down = Some((x,y));
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        self.text_seat.in_touch = true;
        if let Some((sx,sy)) = self.text_seat.edge_down {
            let (dx,dy) = (x-sx, (y-sy).abs());
            if dx >= 52 && dx > dy * 2 {
                if phase == TouchPhase::Up {
                    self.text_seat.edge_down = None;
                    self.text_seat.primary = None;
                    out.extend(self.input(Input::press(Key::Back, Mods(0))));
                    out.extend(self.input(Input::Key { usage: 0, logical: Key::Back, state: KeyState::Release, mods: Mods(0) }));
                }
                self.text_seat.in_touch = false;
                return Some(out);
            }
            if phase != TouchPhase::Up && dy < 16 && dx >= -8 {
                self.text_seat.in_touch = false;
                return Some(out);
            }
            self.text_seat.edge_down = None;
            out.extend(self.input(Input::Pointer { x:sx, y:sy, down:true }));
        }
        out.extend(self.input(Input::Pointer {
            x,
            y,
            down: !matches!(phase, TouchPhase::Up),
        }));
        self.text_seat.in_touch = false;
        if phase == TouchPhase::Up {
            self.text_seat.primary = None;
        }
        Some(out)
    }
}
pub(super) fn paint_shell(seat: &TextSeat, windows: &[Window], tray: &[(u32, alloc::sync::Arc<crate::canvas::Canvas>)], minute: Option<u64>, c: &mut impl Painter) {
    let bounds = c.bounds();
    let strip = if seat.mobile { KeyboardClass::for_screen(bounds.w, bounds.h).strip(seat.visible) } else { desktop::TASKBAR_H };
    if seat.mobile && seat.home { super::home::paint_home(seat, windows, c); }
    if seat.visible && let Some(panel) = &seat.panel {
        // The shared surface also fits a terminal's utility row. The strip covers spare rows.
        c.blit(&panel.canvas, 0, bounds.h.saturating_sub(strip + seat.active_height) as i32);
    }
    if seat.mobile {
        let nav = Rect::new(0, bounds.h as i32 - strip as i32, bounds.w, strip);
        crate::theme::bevel(c, nav, Theme::PANEL, false);
        // A raised button over each part of the strip that takes a tap, clear of the panel's corners.
        let quarter = bounds.w as i32 / 4;
        let side = crate::status::SIDE as i32;
        if strip == 24 {
            c.fill(Rect::new((bounds.w as i32 - 48) / 2, nav.y + 10, 48, 4), Theme::INK);
            for i in 0..6 {
                let cx = (bounds.w * 5 / 6) as i32;
                c.fill(Rect::new(cx-6+i, nav.y+8+i, 2, 2), Theme::INK);
                c.fill(Rect::new(cx+5-i, nav.y+8+i, 2, 2), Theme::INK);
            }
        } else { for (name, left, right) in [
            ("Home", side, quarter - 4),
            ("Search", quarter + 4, bounds.w as i32 - quarter - 4),
            ("Keys", bounds.w as i32 - quarter + 4, bounds.w as i32 - side),
        ] {
            let button = Rect::new(left, nav.y + 5, (right - left).max(0) as u32, NAV - 10);
            crate::theme::bevel(c, button, Theme::FACE, false);
            let width = name.len() as i32 * crate::canvas::char_w();
            c.text(button.x + (button.w as i32 - width) / 2, button.y + (button.h as i32 - crate::canvas::CHAR_H) / 2, name, Theme::INK, button);
        }
        }
    }
    if super::home::bar_shown(seat, bounds.h) {
        super::home::paint_status(seat, tray, minute, c);
    }
}

// Modal children and popups stay with their root app; Home hides the whole family.
pub(super) fn window_visible(
    seat: &TextSeat,
    windows: &[Window],
    focus: Option<u32>,
    w: &Window,
) -> bool {
    if !seat.mobile {
        return true;
    }
    // A tray panel opened on Home is shown over it; one opened on an app goes with that app's family.
    if w.tray && w.parent.is_none() {
        return true;
    }
    if seat.home {
        return false;
    }
    fn root(windows: &[Window], mut id: u32) -> u32 {
        while let Some(parent) = windows.iter().find(|w| w.id == id).and_then(|w| w.parent) {
            id = parent;
        }
        id
    }
    focus.is_some_and(|focus| root(windows, focus) == root(windows, w.id))
}
