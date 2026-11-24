//! Session-owned countdown and notification history. The source of an app notification is
//! its provisioned launcher identity; a client supplies only its brief message.
use super::*;

const SECOND: u64 = 1_000_000_000;
const HISTORY: usize = 24;
const BANNER_TIME: u64 = 6 * SECOND;

#[derive(Clone)]
struct Notice {
    source: String,
    origin: Origin,
    text: String,
    id: u64,
}
#[derive(Clone, PartialEq, Eq)]
enum Origin {
    Timer,
    System,
    App(String),
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Panel {
    #[default]
    Closed,
    Timer,
    History,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Clock,
    History,
    Done,
    Adjust(i32),
    Start,
    Open(u64),
    Dismiss(u64),
    Mute(u64),
    Older,
    Newer,
    Blank,
    Outside,
}
#[derive(Default)]
pub(super) struct Activities {
    panel: Panel,
    notices: Vec<Notice>,
    muted: Vec<Origin>,
    next_id: u64,
    banner: Option<(u64, u64)>,
    duration: Option<u32>,
    deadline: Option<u64>,
    now: u64,
    pub(super) finished: bool,
    bell: bool,
    page: usize,
    press: Option<Button>,
    touch: Option<(u32, u32)>,
    pub(super) open_after_unlock: Option<bool>,
}
fn valid(text: &str) -> bool {
    !text.is_empty() && text.len() <= 160 && !text.chars().any(char::is_control)
}
fn timer_text(seconds: u32) -> String {
    if seconds >= 3600 {
        alloc::format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        alloc::format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}
impl Activities {
    pub(super) fn has_timer(&self) -> bool {
        self.deadline.is_some() || self.finished
    }
    pub(super) fn overlay(&self) -> bool {
        self.panel != Panel::Closed
    }
    pub(super) fn draws(&self) -> bool {
        self.overlay() || self.banner.is_some()
    }
    fn remaining(&self) -> Option<u32> {
        self.deadline
            .map(|d| d.saturating_sub(self.now).div_ceil(SECOND) as u32)
    }
    pub(super) fn locked_text(&self) -> Option<String> {
        if self.finished {
            Some("Timer finished".into())
        } else if let Some(seconds) = self.remaining() {
            Some(alloc::format!("Timer  {}", timer_text(seconds)))
        } else {
            match self.notices.len() {
                0 => None,
                1 => Some("1 notification".into()),
                n => Some(alloc::format!("{n} notifications")),
            }
        }
    }
    fn add(&mut self, source: String, origin: Origin, text: String, banner: bool) {
        self.notices
            .retain(|n| n.origin != origin || n.text != text);
        if self.notices.len() >= HISTORY {
            self.notices.remove(0);
        }
        self.next_id = self.next_id.wrapping_add(1);
        let show = banner && !self.muted.contains(&origin);
        self.notices.push(Notice {
            source,
            origin,
            text,
            id: self.next_id,
        });
        if show {
            self.banner = Some((self.next_id, self.now.saturating_add(BANNER_TIME)));
        }
        self.page = 0;
    }
    fn remove(&mut self, id: u64) {
        if self
            .notices
            .iter()
            .any(|n| n.id == id && n.origin == Origin::Timer)
        {
            self.finished = false;
        }
        self.notices.retain(|n| n.id != id);
        if self.banner.is_some_and(|(shown, _)| shown == id) {
            self.banner = None;
        }
    }
    fn frame(b: Rect) -> Rect {
        let w = b.w.saturating_sub(20).min(400);
        let h = b.h.saturating_sub(12).min(342);
        Rect::new((b.w - w) as i32 / 2, (b.h - h) as i32 / 2, w, h)
    }
    fn rows(frame: Rect) -> usize {
        (frame.h.saturating_sub(112) / 50).max(1) as usize
    }
    fn controls(&self, b: Rect) -> Vec<(Button, Rect, String)> {
        let f = Self::frame(b);
        let mut controls = Vec::new();
        let mut add = |action, x, y, w, h, label: &str| {
            controls.push((action, Rect::new(f.x + x, f.y + y, w, h), label.into()))
        };
        let third = f.w.saturating_sub(24) / 3;
        for (i, (action, label)) in [
            (Button::Clock, "Clock"),
            (Button::History, "Notifications"),
            (Button::Done, "Close"),
        ]
        .into_iter()
        .enumerate()
        {
            add(
                action,
                6 + (third + 4) as i32 * i as i32,
                6,
                third,
                44,
                label,
            );
        }
        let width = f.w.saturating_sub(16);
        let half = width.saturating_sub(4) / 2;
        match self.panel {
            Panel::Timer => {
                if self.deadline.is_none() {
                    for (i, (step, label)) in [
                        (-60, "-1 min"),
                        (60, "+1 min"),
                        (-1, "-1 sec"),
                        (1, "+1 sec"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        add(
                            Button::Adjust(step),
                            8 + (i % 2) as i32 * (half + 4) as i32,
                            108 + (i / 2) as i32 * 48,
                            half,
                            44,
                            label,
                        );
                    }
                }
                add(
                    Button::Start,
                    8,
                    f.h as i32 - 54,
                    width,
                    44,
                    if self.deadline.is_some() {
                        "Cancel timer"
                    } else {
                        "Start timer"
                    },
                );
            }
            Panel::History => {
                let rows = Self::rows(f);
                let page = self.page.min(self.notices.len().saturating_sub(1) / rows);
                for (r, n) in self
                    .notices
                    .iter()
                    .rev()
                    .skip(page * rows)
                    .take(rows)
                    .enumerate()
                {
                    let y = 54 + 50 * r as i32;
                    add(Button::Open(n.id), 8, y, width.saturating_sub(102), 44, "");
                    if n.origin != Origin::Timer {
                        add(
                            Button::Mute(n.id),
                            f.w as i32 - 105,
                            y,
                            53,
                            44,
                            if self.muted.contains(&n.origin) {
                                "Unmute"
                            } else {
                                "Mute"
                            },
                        );
                    }
                    add(Button::Dismiss(n.id), f.w as i32 - 51, y, 44, 44, "x");
                }
                if page > 0 {
                    add(Button::Newer, 8, f.h as i32 - 50, half, 42, "Newer");
                }
                if (page + 1) * rows < self.notices.len() {
                    add(
                        Button::Older,
                        12 + half as i32,
                        f.h as i32 - 50,
                        half,
                        42,
                        "Older",
                    );
                }
            }
            Panel::Closed => {}
        }
        controls
    }
    fn banner_area(b: Rect) -> Rect {
        let w = b.w.saturating_sub(16).min(320);
        Rect::new((b.w - w) as i32 - 8, 48, w, 54)
    }
    fn hit(&self, b: Rect, x: i32, y: i32) -> Option<Button> {
        if self.overlay() {
            self.controls(b)
                .into_iter()
                .find(|(_, r, _)| r.contains(x, y))
                .map(|(a, _, _)| a)
                .or(Some(if Self::frame(b).contains(x, y) {
                    Button::Blank
                } else {
                    Button::Outside
                }))
        } else {
            let (id, _) = self.banner?;
            let r = Self::banner_area(b);
            r.contains(x, y).then_some(if x >= r.x + r.w as i32 - 44 {
                Button::Dismiss(id)
            } else {
                Button::Open(id)
            })
        }
    }
    pub(super) fn paint(&self, c: &mut impl Painter, minute: Option<u64>, twelve_hour: bool) {
        let b = c.bounds();
        if self.overlay() {
            let f = Self::frame(b);
            bevel(c, f, Theme::PANEL, false);
            if self.panel == Panel::Timer {
                let s = timer_text(self.remaining().unwrap_or(self.duration.unwrap_or(60)));
                let time = crate::status::clock_text(minute, twelve_hour);
                c.text(f.x + 12, f.y + 57, &time, Theme::INK, f);
                c.text(
                    f.x + 12,
                    f.y + 82,
                    &alloc::format!("Timer  {s}"),
                    Theme::INK,
                    f,
                );
            } else if self.notices.is_empty() {
                c.text(f.x + 12, f.y + 74, "No notifications", Theme::INK, f);
            }
            for (action, r, label) in self.controls(b) {
                let selected = matches!(
                    (self.panel, action),
                    (Panel::Timer, Button::Clock) | (Panel::History, Button::History)
                );
                super::home::button(
                    c,
                    r,
                    if selected { Theme::TAB } else { Theme::FACE },
                    self.press == Some(action),
                    &label,
                );
                if let Button::Open(id) = action
                    && let Some(n) = self.notices.iter().find(|n| n.id == id)
                {
                    c.text(r.x + 5, r.y + 3, &n.source, Theme::INK, r);
                    c.text(r.x + 5, r.y + 22, &n.text, Theme::INK, r);
                }
            }
        } else if let Some((id, _)) = self.banner
            && let Some(n) = self.notices.iter().find(|n| n.id == id)
        {
            let r = Self::banner_area(b);
            bevel(c, r, Theme::PAPER, false);
            let clip = Rect::new(r.x, r.y, r.w.saturating_sub(48), r.h);
            c.text(r.x + 8, r.y + 6, &n.source, Theme::INK, clip);
            c.text(r.x + 8, r.y + 29, &n.text, Theme::INK, clip);
            super::home::button(
                c,
                Rect::new(r.x + r.w as i32 - 45, r.y + 5, 40, 44),
                Theme::FACE,
                false,
                "x",
            );
        }
    }
}

impl Server {
    pub fn show_clock(&mut self, history: bool) -> Vec<Delivery> {
        if self.phone_locked() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.dismiss_popup(&mut out);
        self.desktop.activities.panel = if history {
            Panel::History
        } else {
            Panel::Timer
        };
        self.desktop.activities.banner = None;
        self.desktop.activities.press = None;
        self.desktop.activities.page = 0;
        self.text_focus_changed(&mut out);
        self.add_damage(self.screen.bounds());
        out
    }
    pub fn take_timer_bell(&mut self) -> bool {
        core::mem::take(&mut self.desktop.activities.bell)
    }
    pub fn tick_activities(&mut self, now: u64) -> Vec<Delivery> {
        let mut out = Vec::new();
        let locked = self.phone_locked();
        let a = &mut self.desktop.activities;
        let old = a.remaining();
        a.now = now;
        let mut changed = old != a.remaining() && (a.panel == Panel::Timer || locked);
        if a.deadline.is_some_and(|d| d <= now) {
            a.deadline = None;
            a.finished = true;
            a.bell = true;
            a.add("Clock".into(), Origin::Timer, "Timer finished".into(), true);
            self.wake_for_timer(&mut out);
            changed = true;
        }
        let a = &mut self.desktop.activities;
        if a.banner.is_some_and(|(_, until)| until <= now) {
            a.banner = None;
            changed = true;
        }
        if !locked && let Some(history) = a.open_after_unlock.take() {
            if !history && a.finished {
                self.dismiss_locked_timer();
            }
            out.extend(self.show_clock(history));
        }
        if changed {
            self.add_damage(self.screen.bounds());
        }
        out
    }
    /// A result from the launcher, on its private channel.
    pub fn system_notification(&mut self, text: &str) {
        if !valid(text) {
            return;
        }
        self.desktop
            .activities
            .add("Oscar".into(), Origin::System, text.into(), true);
        self.add_damage(self.screen.bounds());
    }
    /// Only the launcher supplies the command and the app connection. An app supplies the text.
    pub fn post_notification(
        &mut self,
        client: Client,
        command: &str,
        text: &str,
    ) -> Result<(), Fault> {
        if !valid(text) {
            return Err(Fault::Malformed);
        }
        if !self.text_seat.apps.iter().any(|(id, _)| *id == client) {
            return Err(Fault::Ownership);
        }
        let command = String::from(command);
        let source = self
            .text_seat
            .shell
            .apps
            .iter()
            .find(|a| a.command == command)
            .map_or_else(|| command.clone(), |a| a.name.clone());
        let show = self.phone_locked()
            || !self
                .windows
                .iter()
                .any(|w| w.owner == client && Some(w.id) == self.focus);
        self.desktop
            .activities
            .add(source, Origin::App(command), text.into(), show);
        self.add_damage(self.screen.bounds());
        Ok(())
    }
    fn activity_action(&mut self, button: Button, out: &mut Vec<Delivery>) {
        let a = &mut self.desktop.activities;
        match button {
            Button::Blank => {}
            Button::Clock | Button::History => {
                out.extend(self.show_clock(button == Button::History))
            }
            Button::Done | Button::Outside => {
                a.panel = Panel::Closed;
                self.text_focus_changed(out);
            }
            Button::Adjust(delta) => {
                a.duration = Some((a.duration.unwrap_or(60) as i32 + delta).clamp(1, 86399) as u32)
            }
            Button::Start => {
                if a.deadline.take().is_none() {
                    a.deadline = Some(
                        a.now
                            .saturating_add(a.duration.unwrap_or(60) as u64 * SECOND),
                    );
                }
                a.notices.retain(|n| n.origin != Origin::Timer);
                a.finished = false;
                a.banner = None;
            }
            Button::Older => a.page += 1,
            Button::Newer => a.page = a.page.saturating_sub(1),
            Button::Dismiss(id) => a.remove(id),
            Button::Mute(id) => {
                if let Some(n) = a.notices.iter().find(|n| n.id == id) {
                    if a.muted.contains(&n.origin) {
                        a.muted.retain(|c| c != &n.origin);
                    } else if a.muted.len() < 64 {
                        a.muted.push(n.origin.clone());
                    }
                }
            }
            Button::Open(id) => {
                if let Some(origin) = a
                    .notices
                    .iter()
                    .find(|n| n.id == id)
                    .map(|n| n.origin.clone())
                {
                    a.remove(id);
                    if origin == Origin::Timer {
                        out.extend(self.show_clock(false));
                    } else {
                        a.panel = Panel::Closed;
                        self.text_focus_changed(out);
                        if let Origin::App(command) = origin {
                            self.text_seat.shell.open = Some(command);
                        }
                    }
                }
            }
        }
        self.add_damage(self.screen.bounds());
    }
    pub(super) fn activity_input(&mut self, input: Input, out: &mut Vec<Delivery>) -> bool {
        let bounds = self.screen.bounds();
        let a = &mut self.desktop.activities;
        if !a.draws() && a.press.is_none() && a.touch.is_none() {
            return false;
        }
        match input {
            Input::Touch {
                device,
                id,
                x,
                y,
                phase,
                ..
            } => {
                use crate::protocol::TouchPhase::*;
                if phase == Down
                    && a.touch.is_none()
                    && (a.overlay() || a.hit(bounds, x, y).is_some())
                {
                    a.touch = Some((device, id));
                }
                if a.touch != Some((device, id)) {
                    return a.overlay();
                }
                if phase == Cancel {
                    a.touch = None;
                    a.press = None;
                    return true;
                }
                if phase == Up {
                    a.touch = None;
                }
                self.activity_pointer(x, y, phase != Up, out);
                true
            }
            Input::Pointer { x, y, down } => self.activity_pointer(x, y, down, out),
            _ if a.overlay() => {
                let key = match input {
                    Input::SeatKey {
                        usage,
                        state: KeyState::Press,
                        modifiers,
                    } => Some(self.layout.key(usage, KeyState::Press, modifiers).key),
                    Input::Key {
                        logical,
                        state: KeyState::Press,
                        ..
                    } => Some(logical),
                    _ => None,
                };
                let action = match key {
                    Some(Key::Escape | Key::Back) => Some(Button::Done),
                    Some(Key::Enter) if a.panel == Panel::Timer => Some(Button::Start),
                    Some(Key::Up) if a.panel == Panel::Timer => Some(Button::Adjust(60)),
                    Some(Key::Down) if a.panel == Panel::Timer => Some(Button::Adjust(-60)),
                    Some(Key::Right) if a.panel == Panel::Timer => Some(Button::Adjust(1)),
                    Some(Key::Left) if a.panel == Panel::Timer => Some(Button::Adjust(-1)),
                    Some(Key::Tab) => Some(if a.panel == Panel::Timer {
                        Button::History
                    } else {
                        Button::Clock
                    }),
                    Some(Key::Enter) => a.notices.last().map(|n| Button::Open(n.id)),
                    _ => None,
                };
                if let Some(action) = action {
                    self.activity_action(action, out);
                }
                true
            }
            _ => false,
        }
    }
    fn activity_pointer(&mut self, x: i32, y: i32, down: bool, out: &mut Vec<Delivery>) -> bool {
        let b = self.screen.bounds();
        let a = &mut self.desktop.activities;
        let hit = a.hit(b, x, y);
        if down {
            if a.press.is_none() {
                a.press = hit;
            }
        } else if let Some(press) = a.press.take() {
            if Some(press) == hit {
                self.activity_action(press, out);
            }
            return true;
        }
        a.overlay() || a.press.is_some() || hit.is_some()
    }
    pub(super) fn dismiss_locked_timer(&mut self) {
        let a = &mut self.desktop.activities;
        a.notices.retain(|n| n.origin != Origin::Timer);
        a.finished = false;
        a.banner = None;
        self.add_damage(self.screen.bounds());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &mut Server, key: Key) {
        s.input(Input::press(key, Mods(0)));
        s.input(Input::Key { usage: 0, logical: key, state: KeyState::Release, mods: Mods(0) });
    }
    fn tap(s: &mut Server, x: i32, y: i32) {
        for down in [true, false] {
            s.input(Input::Pointer { x, y, down });
        }
    }
    fn session() -> Server {
        let mut s = Server::new(360, 780).unwrap();
        s.set_input_service(90, true);
        s.enable_phone_lock();
        s.set_lock_credential(Some(false));
        key(&mut s, Key::Enter);
        s
    }
    fn start_one_second(s: &mut Server) {
        s.show_clock(false);
        key(s, Key::Down);
        key(s, Key::Enter);
        key(s, Key::Escape);
        assert!(!s.desktop.activities.overlay());
    }
    #[test]
    fn countdown_wakes_the_lock_screen_and_requires_unlock_to_open() {
        let mut s = session();
        s.tick_activities(SECOND);
        start_one_second(&mut s);
        assert_eq!(
            s.desktop.activities.locked_text().as_deref(),
            Some("Timer  0:01")
        );
        s.set_lock_credential(Some(true));
        key(&mut s, Key::Power);
        assert!(s.phone_locked());
        assert!(s.render().pixels().iter().all(|p| *p == 0));
        s.tick_activities(2 * SECOND);
        assert!(s.render().pixels().iter().any(|p| *p != 0));
        assert!(s.take_timer_bell());
        assert!(!s.take_timer_bell());
        assert_eq!(
            s.desktop.activities.locked_text().as_deref(),
            Some("Timer finished")
        );
        tap(&mut s, 120, 420);
        assert!(s.phone_locked());
        assert!(!s.desktop.activities.overlay());
        for c in "583194".chars() {
            key(&mut s, Key::Character(c));
        }
        assert_eq!(s.take_passcode_attempt(), Some(*b"583194"));
        s.finish_passcode(true);
        s.phone_idle(3 * SECOND);
        s.tick_activities(3 * SECOND);
        assert!(!s.phone_locked());
        assert_eq!(s.desktop.activities.panel as u8, Panel::Timer as u8);
        assert!(
            !s.desktop.activities.finished,
            "opening the alert acknowledges it"
        );
    }
    #[test]
    fn lock_dismiss_leaves_the_device_locked_and_preserves_other_notifications() {
        let mut s = session();
        s.system_notification("Saved");
        start_one_second(&mut s);
        key(&mut s, Key::Power);
        s.tick_activities(SECOND);
        tap(&mut s, 236, 420);
        assert!(s.phone_locked());
        assert!(!s.desktop.activities.finished);
        assert_eq!(
            s.desktop.activities.locked_text().as_deref(),
            Some("1 notification")
        );
    }
    #[test]
    fn notification_identity_history_mute_and_reopen_are_session_owned() {
        let mut s = session();
        s.set_home_apps(vec![HomeApp {
            command: "chat".into(),
            name: "Oscar Chat".into(),
        }]);
        assert_eq!(s.post_notification(8, "chat", "bad"), Err(Fault::Ownership));
        s.name_app(8, "oscar-chat-gui");
        assert_eq!(
            s.post_notification(8, "chat", "bad\nline"),
            Err(Fault::Malformed)
        );
        s.post_notification(8, "chat", "Reply ready").unwrap();
        s.tick_activities(BANNER_TIME + 1);
        assert!(s.desktop.activities.banner.is_none());
        let first = s.desktop.activities.notices[0].clone();
        assert_eq!(first.source, "Oscar Chat");
        s.activity_action(Button::Mute(first.id), &mut Vec::new());
        s.post_notification(8, "chat", "Another reply").unwrap();
        assert!(s.desktop.activities.banner.is_none());
        key(&mut s, Key::Power);
        assert_eq!(
            s.desktop.activities.locked_text().as_deref(),
            Some("2 notifications")
        );
        assert!(s.show_clock(true).is_empty() && !s.desktop.activities.overlay());
        key(&mut s, Key::Power);
        key(&mut s, Key::Enter);
        s.show_clock(true);
        key(&mut s, Key::Enter);
        assert_eq!(s.take_home_open().as_deref(), Some("chat"));
        assert_eq!(s.desktop.activities.notices.len(), 1);
    }
}
