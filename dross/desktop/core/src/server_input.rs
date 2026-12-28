//! The compositor brokers one revocable text session. The input service never owns application focus.
use super::*;
use crate::input::TextState;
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
    pub mobile: bool,
    pub home: bool,
    pub session: u64,
    pub states: Vec<(u32, TextState)>,
    pub captured: bool,
    pub nav_down: Option<(i32, i32)>,
    pub last_sequence: u32,
    pub frames: Vec<(u32, Vec<TouchPoint>)>,
    pub contacts: Vec<(u32, u32)>,
    pub primary: Option<(u32, u32)>,
    pub home_down: Option<(i32, i32)>,
    pub hidden: Vec<(u32, u64)>,
    pub apps: Vec<(Client, String)>,
    pub shell: super::home::Shell,
    /// A touch is being handled as the pointer.
    pub in_touch: bool,
    /// The pointer was last moved by a finger, so there is nothing to draw one at.
    pub pointer_hidden: bool,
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
        if self.screen.height() < 500 {
            170
        } else if self.screen.width() < 600 {
            260
        } else {
            320
        }
    }
    pub fn work_size(&self) -> (u32, u32) {
        let nav = if self.text_seat.mobile { NAV } else { desktop::TASKBAR_H };
        let panel = if self.text_seat.visible {
            self.text_seat
                .panel
                .as_ref()
                .map_or(0, |p| p.canvas.height())
        } else {
            0
        };
        (
            self.screen.width() - BORDER * 2,
            self.screen
                .height()
                .saturating_sub(self.status_height() + nav + panel + TITLE_H + BORDER)
                .max(80),
        )
    }
    fn panel_rect(&self) -> Rect {
        let h = self
            .text_seat
            .panel
            .as_ref()
            .map_or(0, |p| p.canvas.height());
        Rect::new(
            0,
            (self.screen.height() - h - if self.text_seat.mobile { NAV } else { desktop::TASKBAR_H }) as i32,
            self.screen.width(),
            h,
        )
    }
    fn text_context(&self) -> Option<TextState> {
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
                if !self.owns_focus(client, p.window) {
                    return Ok(true);
                }
                let previous = self.text_context().map(|s| s.widget);
                self.text_seat.states.retain(|(id, _)| *id != p.window);
                if let Some(s) = state {
                    if !s.valid() {
                        return Err(Fault::Malformed);
                    }
                    self.text_seat.states.push((p.window, s.clone()))
                }
                if previous != state.as_ref().map(|s| s.widget) {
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
                let previous = self.text_context().map(|s| s.widget);
                self.text_seat.states.retain(|(id, _)| *id != p.window);
                if let Some(s) = &reply.state {
                    self.text_seat.states.push((p.window, s.clone()))
                }
                if previous != reply.state.as_ref().map(|s| s.widget) {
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
        // An empty name is what an invalid-UTF-8 launcher name decodes to (the sync request
        // an older server takes as its `CLOS` barrier). No app has it: a close or activate by
        // that name must find nothing.
        if !name.is_empty() && self.text_seat.apps.len() < MAX_WINDOWS {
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
        if self.text_seat.nav_down.is_none() && self.text_seat.home_down.is_none() && self.status_pointer(x, y, down) {
            return true;
        }
        if self.text_seat.mobile
            && (y >= self.screen.height() as i32 - NAV as i32 || self.text_seat.nav_down.is_some())
        {
            if down {
                self.text_seat.nav_down.get_or_insert((x, y));
            } else if let Some((sx, sy)) = self.text_seat.nav_down.take() {
                if sy - y > 24 || sx < (self.screen.width() / 4) as i32 {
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
    pub(super) fn touch_pointer(&mut self, input: Input) -> Option<Vec<Delivery>> {
        let Input::Touch {
            device,
            id,
            x,
            y,
            phase,
            ..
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
            self.text_seat.home_down = None;
            return Some(out);
        }
        self.text_seat.in_touch = true;
        let out = self.input(Input::Pointer {
            x,
            y,
            down: !matches!(phase, TouchPhase::Up),
        });
        self.text_seat.in_touch = false;
        if phase == TouchPhase::Up {
            self.text_seat.primary = None;
        }
        Some(out)
    }
}
pub(super) fn paint_shell(seat: &TextSeat, windows: &[Window], tray: &[(u32, alloc::sync::Arc<crate::canvas::Canvas>)], minute: Option<u64>, c: &mut impl Painter) {
    let bounds = c.bounds();
    if seat.mobile {
        if seat.home {
            super::home::paint_home(seat, windows, c);
        }
        let nav = Rect::new(0, bounds.h as i32 - NAV as i32, bounds.w, NAV);
        crate::theme::bevel(c, nav, Theme::PANEL, false);
        // A raised button over each part of the strip that takes a tap, clear of the panel's corners.
        let quarter = bounds.w as i32 / 4;
        let side = crate::status::SIDE as i32;
        for (name, left, right) in [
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
    if seat.visible
        && let Some(p) = &seat.panel
    {
        c.blit(
            &p.canvas,
            0,
            bounds.h as i32 - p.canvas.height() as i32 - if seat.mobile { NAV as i32 } else { desktop::TASKBAR_H as i32 },
        );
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
