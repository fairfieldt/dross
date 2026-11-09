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
}
impl Server {
    /// Trusted bootstrap only; ordinary window connections cannot select an input service.
    pub fn set_input_service(&mut self, client: Client, mobile: bool) {
        self.text_seat.client = Some(client);
        self.text_seat.mobile = mobile;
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
                .saturating_sub(nav + panel + TITLE_H + BORDER)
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
    fn resize_input_area(&mut self, out: &mut Vec<Delivery>) {
        if !self.text_seat.mobile && self.text_seat.panel.is_none() {
            return;
        }
        if self.text_seat.mobile {
            let size = self.work_size();
            for w in &mut self.windows {
                if w.popup {
                    continue;
                }
                if w.pending.is_none() {
                    if w.parent.is_none() {
                        w.x = 0;
                        w.y = 0;
                        w.request_size(size, out);
                    } else {
                        let target = (w.front.width().min(size.0), w.front.height().min(size.1));
                        w.x = w.x.clamp(0, (size.0 as i32 - target.0 as i32).max(0));
                        w.y = w.y.clamp(0, (size.1 as i32 - target.1 as i32).max(0));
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
            if down {
                self.text_seat.home_down.get_or_insert((x, y));
            } else {
                let Some((sx, sy)) = self.text_seat.home_down.take() else {
                    return true;
                };
                if y - sy > 32 {
                    self.launcher_wanted = true;
                    return true;
                }
                if (sx - x).abs() > 24 || (sy - y).abs() > 24 {
                    return true;
                }
                let row = y.saturating_sub(80) / 48;
                if y < 80 {
                    self.launcher_wanted = true;
                } else if let Some(w) = self
                    .windows
                    .iter()
                    .rev()
                    .filter(|w| !w.popup && w.parent.is_none())
                    .nth(row as usize)
                {
                    let id = self.input_window(w.id);
                    self.raise(id);
                    self.text_seat.home = false;
                    self.set_focus(Some(id), out);
                }
            }
            return true;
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
        let out = self.input(Input::Pointer {
            x,
            y,
            down: !matches!(phase, TouchPhase::Up),
        });
        if phase == TouchPhase::Up {
            self.text_seat.primary = None;
        }
        Some(out)
    }
}
pub(super) fn paint_shell(seat: &TextSeat, windows: &[Window], c: &mut impl Painter) {
    let bounds = c.bounds();
    if seat.mobile {
        if seat.home {
            let search = Rect::new(12, 20, bounds.w - 24, 44);
            crate::theme::bevel(c, search, Theme::FACE, false);
            c.text(24, 32, "Search apps", Theme::INK, search);
            for (row, w) in windows
                .iter()
                .rev()
                .filter(|w| !w.popup && w.parent.is_none())
                .enumerate()
            {
                let rect = Rect::new(12, 80 + row as i32 * 48, bounds.w - 24, 44);
                crate::theme::bevel(c, rect, Theme::FACE, false);
                c.text(24, rect.y + 10, &w.title, Theme::INK, rect);
            }
        }
        let nav = Rect::new(0, bounds.h as i32 - NAV as i32, bounds.w, NAV);
        crate::theme::bevel(c, nav, Theme::PANEL, false);
        c.text(8, nav.y + 8, "Home", Theme::INK, nav);
        c.text(
            bounds.w as i32 / 2 - 24,
            nav.y + 8,
            "Search",
            Theme::INK,
            nav,
        );
        c.text(bounds.w as i32 - 44, nav.y + 8, "Keys", Theme::INK, nav);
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
