//! The phone's power button, idle lock and trusted passcode entry. Applications never get
//! the passcode, its key events, or a frame while the lock screen is covering them.
use super::*;
use crate::protocol::TouchPhase;

const IDLE_NS: u64 = 120_000_000_000;
const GLANCE_NS: u64 = 30_000_000_000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Screen {
    #[default]
    Disabled,
    Open,
    Asleep,
    Glance,
    Passcode,
    Enroll,
    Confirm,
    Saving,
}

#[derive(Default)]
pub(super) struct Lock {
    screen: Screen,
    credential: Option<bool>,
    digits: [u8; 6],
    first: [u8; 6],
    enrollment: Option<[u8; 6]>,
    count: usize,
    attempt: Option<[u8; 6]>,
    checking: bool,
    accepted: bool,
    refused: bool,
    revoke: bool,
    touch: Option<(u32, u32)>,
    start: Option<(i32, i32)>,
    last_input: u64,
    now: u64,
}
impl Lock {
    pub(super) fn showing(&self) -> bool {
        !matches!(self.screen, Screen::Disabled | Screen::Open)
    }
    fn clear_entry(&mut self) {
        self.digits.fill(0);
        self.first.fill(0);
        self.enrollment = None;
        self.count = 0;
        self.attempt = None;
        self.accepted = false;
        self.refused = false;
        self.start = None;
        self.touch = None;
    }
    fn change(&mut self, screen: Screen) {
        self.clear_entry();
        self.screen = screen;
        self.last_input = self.now;
    }
}
impl Server {
    pub fn phone_locked(&self) -> bool {
        self.text_seat.lock.showing()
    }
    pub(super) fn phone_lock_enabled(&self) -> bool {
        self.text_seat.lock.screen != Screen::Disabled
    }
    pub(super) fn lock_phone(&mut self) {
        let lock = &mut self.text_seat.lock;
        lock.revoke |= !lock.showing();
        lock.change(Screen::Asleep);
        self.add_damage(self.screen.bounds());
    }
    pub(super) fn phone_power_press(&mut self, out: &mut Vec<Delivery>) {
        let next = if self.text_seat.lock.screen == Screen::Asleep { Screen::Glance } else { Screen::Asleep };
        self.phone_screen(next, out);
    }
    /// After confirming the new code, wait for the store to acknowledge a durable create.
    pub fn take_passcode_enrollment(&mut self) -> Option<[u8; 6]> {
        let lock = &mut self.text_seat.lock;
        let digits = lock.enrollment.take()?;
        // Until durable creation completes, waking again cannot take the no-passcode path.
        lock.credential = None;
        Some(digits)
    }
    pub fn finish_enrollment(&mut self, success: bool) {
        let lock = &mut self.text_seat.lock;
        if success {
            lock.credential = Some(true);
        }
        if lock.screen == Screen::Saving {
            lock.change(if success {
                Screen::Glance
            } else {
                Screen::Enroll
            });
            lock.refused = !success;
        }
        self.add_damage(self.screen.bounds());
    }
    /// Real phone platforms enable this once. Missing credential state keeps the phone locked.
    pub fn enable_phone_lock(&mut self) {
        if self.text_seat.lock.screen == Screen::Disabled {
            self.set_power_key(PowerKey::Lock);
            self.text_seat.lock.change(Screen::Glance);
            self.add_damage(self.screen.bounds());
        }
    }
    /// Only the session's private credential service may report this.
    pub fn set_lock_credential(&mut self, credential: Option<bool>) {
        let lock = &mut self.text_seat.lock;
        if lock.credential == credential {
            return;
        }
        lock.credential = credential;
        if credential.is_none() && lock.screen == Screen::Open {
            // Block app requests at once. Deliver focus and input revocation on this frame.
            lock.revoke = true;
        }
        if lock.showing() || credential.is_none() && lock.screen == Screen::Open {
            lock.change(Screen::Glance);
        }
        self.add_damage(self.screen.bounds());
    }
    /// Six ASCII digits for the credential service. At most one request can be in flight.
    pub fn take_passcode_attempt(&mut self) -> Option<[u8; 6]> {
        let lock = &mut self.text_seat.lock;
        let digits = lock.attempt.take()?;
        lock.checking = true;
        Some(digits)
    }
    pub fn finish_passcode(&mut self, success: bool) {
        let lock = &mut self.text_seat.lock;
        if core::mem::take(&mut lock.checking) && lock.screen == Screen::Passcode && lock.count == 6
        {
            lock.clear_entry();
            lock.accepted = success;
            lock.refused = !success;
            self.add_damage(self.screen.bounds());
        }
    }
    /// Call with the monotonic clock each frame. Time spent before the lock service starts
    /// does not count towards the first idle deadline.
    pub fn phone_idle(&mut self, now: u64) -> Vec<Delivery> {
        let mut out = Vec::new();
        let lock = &mut self.text_seat.lock;
        if lock.screen == Screen::Disabled {
            return out;
        }
        if lock.now == 0 {
            lock.last_input = now;
        }
        lock.now = now;
        if lock.revoke {
            let screen = lock.screen;
            self.phone_screen(screen, &mut out);
        } else if lock.accepted {
            self.phone_screen(Screen::Open, &mut out);
        } else if matches!(
            lock.screen,
            Screen::Open | Screen::Glance | Screen::Passcode | Screen::Enroll | Screen::Confirm
        ) && now.saturating_sub(lock.last_input)
            >= if lock.screen == Screen::Open {
                IDLE_NS
            } else {
                GLANCE_NS
            }
        {
            self.phone_screen(Screen::Asleep, &mut out);
        }
        out
    }
    fn phone_screen(&mut self, screen: Screen, out: &mut Vec<Delivery>) {
        let was_locked = self.text_seat.lock.showing();
        self.text_seat.lock.change(screen);
        if matches!(screen, Screen::Asleep | Screen::Glance) {
            self.desktop.activities.open_after_unlock = None;
        }
        if (!was_locked || core::mem::take(&mut self.text_seat.lock.revoke))
            && self.text_seat.lock.showing()
        {
            self.dismiss_popup(out);
            self.finish_switch(false, out);
            self.down = false;
            self.capture = None;
            self.drag = None;
            self.resize = None;
            self.may_paste = false;
            self.may_popup = false;
            self.keyboard = (0, [0; 6]);
            self.layout.forget_dead();
            self.text_seat.nav_down = None;
            self.text_seat.edge_down = None;
            self.text_seat.nav_lifted_at = None;
            self.text_seat.home_down = None;
            self.text_seat.shell.bar_start = None;
            self.text_seat.primary = None;
            self.text_seat.editing = Default::default();
            self.text_seat.frames.clear();
            if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
                out.push(Self::delivery(w, 0, Message::Focus(false)));
            }
        }
        if screen == Screen::Open
            && let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus)
        {
            out.push(Self::delivery(w, 0, Message::Focus(true)));
        }
        self.text_focus_changed(out);
        self.add_damage(self.screen.bounds());
    }
    pub(super) fn wake_for_timer(&mut self, out: &mut Vec<Delivery>) {
        if self.text_seat.lock.screen == Screen::Asleep {
            self.phone_screen(Screen::Glance, out);
        }
    }
    fn unlock_requested(&mut self, out: &mut Vec<Delivery>) {
        match self.text_seat.lock.credential {
            Some(false) => self.phone_screen(Screen::Open, out),
            Some(true) => self.phone_screen(Screen::Passcode, out),
            None => {}
        }
    }
    fn lock_digit(&mut self, key: usize, out: &mut Vec<Delivery>) {
        let lock = &mut self.text_seat.lock;
        if lock.attempt.is_some() || lock.checking {
            return;
        }
        match key {
            9 => {
                self.phone_screen(Screen::Glance, out);
                return;
            }
            11 => {
                if lock.count > 0 {
                    lock.count -= 1;
                    lock.digits[lock.count] = 0;
                }
            }
            _ if key <= 10 && lock.count < 6 => {
                lock.refused = false;
                lock.digits[lock.count] = b'0' + if key == 10 { 0 } else { key as u8 + 1 };
                lock.count += 1;
                if lock.count == 6 {
                    match lock.screen {
                        Screen::Enroll => {
                            let digits = lock.digits;
                            lock.change(Screen::Confirm);
                            lock.first = digits;
                        }
                        Screen::Confirm if lock.digits == lock.first => {
                            let digits = lock.digits;
                            lock.change(Screen::Saving);
                            lock.enrollment = Some(digits);
                        }
                        Screen::Confirm => {
                            lock.change(Screen::Enroll);
                            lock.refused = true;
                        }
                        Screen::Passcode => {
                            lock.attempt = Some(lock.digits);
                            lock.digits.fill(0);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        self.add_damage(self.screen.bounds());
    }
    fn lock_pointer(&mut self, x: i32, y: i32, down: bool, out: &mut Vec<Delivery>) {
        let bounds = self.screen.bounds();
        let lock = &mut self.text_seat.lock;
        if down {
            lock.start.get_or_insert((x, y));
            return;
        }
        let Some((sx, sy)) = lock.start.take() else {
            return;
        };
        let tap = (sx - x).abs() < 16 && (sy - y).abs() < 16;
        match lock.screen {
            Screen::Asleep if tap => self.phone_screen(Screen::Glance, out),
            Screen::Glance
                if tap
                    && self.desktop.activities.locked_text().is_some()
                    && activity_button(bounds, false).contains(sx, sy) =>
            {
                self.desktop.activities.open_after_unlock =
                    Some(!self.desktop.activities.has_timer());
                self.unlock_requested(out);
            }
            Screen::Glance
                if tap
                    && self.desktop.activities.finished
                    && activity_button(bounds, true).contains(sx, sy) =>
            {
                self.dismiss_locked_timer();
            }
            Screen::Glance
                if (sy > bounds.h as i32 / 2 && sy - y >= 40 && (sx - x).abs() < sy - y)
                    || (tap && open_button(bounds).contains(sx, sy)) =>
            {
                self.unlock_requested(out)
            }
            Screen::Glance
                if tap
                    && lock.credential == Some(false)
                    && enroll_button(bounds).contains(sx, sy) =>
            {
                self.phone_screen(Screen::Enroll, out)
            }
            Screen::Passcode | Screen::Enroll | Screen::Confirm if tap => {
                if let Some(k) = (0..12).find(|k| {
                    pad_key(bounds, *k).contains(sx, sy) && pad_key(bounds, *k).contains(x, y)
                }) {
                    self.lock_digit(k, out);
                }
            }
            _ => {}
        }
    }
    pub(super) fn phone_lock_input(&mut self, input: Input, out: &mut Vec<Delivery>) -> bool {
        if self.text_seat.lock.screen == Screen::Disabled {
            return false;
        }
        self.text_seat.lock.last_input = self.text_seat.lock.now;
        let key = match input {
            Input::Key { logical, state, .. } => Some((logical, state)),
            Input::SeatKey {
                usage,
                state,
                modifiers,
            } if usage == 0x66 || self.text_seat.lock.showing() => {
                Some((self.layout.key(usage, state, modifiers).key, state))
            }
            _ => None,
        };
        if let Some((Key::Power, state)) = key {
            self.power_key(state, out);
            return true;
        }
        if !self.text_seat.lock.showing() {
            return false;
        }
        match input {
            Input::TouchFrame { .. } => return false, // split it into contacts first
            Input::Touch {
                device,
                id,
                x,
                y,
                phase,
                ..
            } => {
                let lock = &mut self.text_seat.lock;
                if phase == TouchPhase::Down && lock.touch.is_none() {
                    lock.touch = Some((device, id));
                }
                if lock.touch == Some((device, id)) {
                    if matches!(phase, TouchPhase::Cancel | TouchPhase::Up) {
                        lock.touch = None;
                    }
                    if phase == TouchPhase::Cancel {
                        lock.start = None;
                    } else {
                        self.lock_pointer(x, y, phase != TouchPhase::Up, out);
                    }
                }
            }
            Input::Pointer { x, y, down } => self.lock_pointer(x, y, down, out),
            _ => {
                if let Some((key, KeyState::Press)) = key {
                    match (self.text_seat.lock.screen, key) {
                        (Screen::Asleep, _) => self.phone_screen(Screen::Glance, out),
                        (Screen::Glance, Key::Enter | Key::Character(' ')) => {
                            self.unlock_requested(out)
                        }
                        (Screen::Passcode | Screen::Enroll | Screen::Confirm, Key::Escape) => {
                            self.lock_digit(9, out)
                        }
                        (Screen::Passcode | Screen::Enroll | Screen::Confirm, Key::Backspace) => {
                            self.lock_digit(11, out)
                        }
                        (
                            Screen::Passcode | Screen::Enroll | Screen::Confirm,
                            Key::Character(c),
                        ) if c.is_ascii_digit() => self.lock_digit(
                            if c == '0' {
                                10
                            } else {
                                (c as u8 - b'1') as usize
                            },
                            out,
                        ),
                        _ => {}
                    }
                }
            }
        }
        true
    }
}

fn activity_button(b: Rect, dismiss: bool) -> Rect {
    let y = (b.h as i32 / 2 + 16).min(b.h as i32 - 178);
    Rect::new(b.w as i32 / 2 + if dismiss { 2 } else { -96 }, y, 94, 44)
}
fn open_button(b: Rect) -> Rect {
    Rect::new((b.w as i32 - 144) / 2, b.h as i32 - 78, 144, 48)
}
fn enroll_button(b: Rect) -> Rect {
    let open = open_button(b);
    Rect::new(open.x, open.y - 52, open.w, open.h)
}
fn pad_key(b: Rect, k: usize) -> Rect {
    let pitch = (b.h.saturating_sub(90) / 4).clamp(44, 64);
    Rect::new(
        (b.w as i32 - 3 * pitch as i32) / 2 + (k % 3) as i32 * pitch as i32,
        (b.h as i32 - 4 * pitch as i32) / 2 + 22 + (k / 3) as i32 * pitch as i32,
        pitch - 4,
        pitch - 4,
    )
}
fn centered(c: &mut impl Painter, text: &str, y: i32, color: u32) {
    let b = c.bounds();
    c.text(
        (b.w as i32 - text.chars().count() as i32 * crate::canvas::char_w()) / 2,
        y,
        text,
        color,
        b,
    );
}
pub(super) fn paint(lock: &Lock, desktop: &desktop::Desktop, c: &mut impl Painter) {
    let b = c.bounds();
    c.fill(
        b,
        if lock.screen == Screen::Asleep {
            0
        } else {
            Theme::TITLE
        },
    );
    if lock.screen == Screen::Asleep {
        return;
    }
    if lock.screen == Screen::Saving {
        centered(c, "Saving passcode", (b.h / 2) as i32, Theme::PAPER);
        return;
    }
    if matches!(
        lock.screen,
        Screen::Passcode | Screen::Enroll | Screen::Confirm
    ) {
        let top = pad_key(b, 0).y;
        let title = match (lock.screen, lock.refused) {
            (Screen::Enroll, true) => "Try a new passcode",
            (Screen::Enroll, false) => "Set a six-digit passcode",
            (Screen::Confirm, _) => "Confirm passcode",
            (_, true) => "Incorrect passcode",
            _ => "Enter passcode",
        };
        centered(c, title, top - 48, Theme::PAPER);
        centered(c, &"*".repeat(lock.count), top - 24, Theme::PAPER);
        for (i, label) in [
            "1", "2", "3", "4", "5", "6", "7", "8", "9", "Cancel", "0", "Delete",
        ]
        .into_iter()
        .enumerate()
        {
            super::home::button(c, pad_key(b, i), Theme::FACE, false, label);
        }
        return;
    }
    let time = crate::status::clock_text(desktop.minute, desktop.twelve_hour);
    let scale = if b.w >= 260 { 3 } else { 2 };
    let width = time.len() as u32 * crate::canvas::char_w() as u32;
    if let Ok(mut label) = Canvas::new(width, crate::canvas::CHAR_H as u32) {
        label.fill(label.bounds(), Theme::TITLE);
        label.text(0, 0, &time, Theme::PAPER, label.bounds());
        let origin = (b.w as i32 - (width * scale) as i32) / 2;
        for y in 0..label.height() {
            for x in 0..width {
                let coverage = label.pixels()[(y * width + x) as usize];
                if coverage != Theme::TITLE {
                    c.fill(
                        Rect::new(
                            origin + (x * scale) as i32,
                            (b.h / 4 + y * scale) as i32,
                            scale,
                            scale,
                        ),
                        coverage,
                    );
                }
            }
        }
    }
    if let Some(epoch) = desktop.seconds {
        let local = epoch as i64 + desktop.zone.map_or(0, |z| z.offset_at(epoch as i64)) as i64;
        let (_, month, day) = crate::timezone::civil(local.div_euclid(86400));
        let weekday = [
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
        ][local.div_euclid(86400).rem_euclid(7) as usize];
        let month = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ][month as usize - 1];
        centered(
            c,
            &alloc::format!("{weekday}, {month} {day}"),
            (b.h / 4) as i32 - 24,
            Theme::PAPER,
        );
    }
    if let Some(summary) = desktop.activities.locked_text() {
        let open = activity_button(b, false);
        centered(c, &summary, open.y - 22, Theme::PAPER);
        super::home::button(c, open, Theme::FACE, false, "Open");
        if desktop.activities.finished {
            super::home::button(c, activity_button(b, true), Theme::FACE, false, "Dismiss");
        }
    }
    if lock.credential == Some(false) {
        super::home::button(c, enroll_button(b), Theme::FACE, false, "Set Passcode");
    }
    if lock.credential.is_some() {
        super::home::button(c, open_button(b), Theme::FACE, false, "Unlock");
        c.fill(
            Rect::new((b.w as i32 - 60) / 2, b.h as i32 - 15, 60, 4),
            Theme::PAPER,
        );
    } else {
        centered(
            c,
            "Loading passcode settings",
            b.h as i32 - 72,
            Theme::PAPER,
        );
    }
}
