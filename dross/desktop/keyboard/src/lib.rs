//! System keyboard layout, touch state and rendering. No window focus or document ownership.
#![no_std]
extern crate alloc;
mod phone;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use oscar_desktop::keyboard_geometry::KeyboardClass;
use oscar_desktop::{
    canvas::{Canvas, Rect, char_w},
    input::{EditCommand, EnterAction, InputOptions, Purpose},
    protocol::{Key, Mods},
    theme::{Theme, bevel},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Character(char),
    Modifier(u8),
    Erase,
    Enter,
    Hide,
    Symbols,
    Navigation(Key),
}
#[derive(Clone, Debug)]
pub struct KeyCap {
    pub label: String,
    pub rect: Rect,
    pub cell: Rect,
    pub action: Action,
}
#[derive(Clone, Debug)]
struct Contact {
    id: u64,
    key: usize,
    origin: Action,
    started: u64,
    repeated: bool,
}
pub struct Keyboard {
    pub keys: Vec<KeyCap>,
    pub width: u32,
    pub height: u32,
    screen_height: u32,
    pub options: InputOptions,
    pub mods: Mods,
    pub caps: bool,
    pub symbols: bool,
    contacts: Vec<Contact>,
    last_shift: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Edit(EditCommand),
    Hide,
}
pub fn panel_height(width: u32, height: u32) -> u32 {
    KeyboardClass::for_screen(width, height).height(Purpose::Text)
}
impl Keyboard {
    pub fn new(width: u32, screen_height: u32) -> Self {
        let mut k = Self {
            keys: Vec::new(),
            width,
            height: panel_height(width, screen_height),
            screen_height,
            options: InputOptions::default(),
            mods: Mods::default(),
            caps: false,
            symbols: false,
            contacts: Vec::new(),
            last_shift: 0,
        };
        k.layout();
        k
    }
    pub fn context(&mut self, options: InputOptions) {
        self.cancel();
        self.symbols = false;
        self.options = options;
        self.height = self.class().height(options.purpose);
        self.layout()
    }
    pub fn cancel(&mut self) {
        self.contacts.clear();
        self.mods = Mods::default();
        self.caps = false;
        self.last_shift = 0;
    }
    pub fn class(&self) -> KeyboardClass {
        KeyboardClass::for_screen(self.width, self.screen_height)
    }
    fn row(&mut self, y: u32, h: u32, x: u32, width: u32, items: &[(String, Action, u32)]) {
        let total: u32 = items.iter().map(|i| i.2).sum();
        let mut used = 0;
        for (label, action, weight) in items {
            let left = x + width * used / total;
            used += weight;
            let right = x + width * used / total;
            self.keys.push(KeyCap {
                label: label.clone(),
                action: *action,
                cell: Rect::new(left as i32, y as i32, right - left, h),
                rect: Rect::new(left as i32 + 2, y as i32 + 2, right - left - 4, h - 4),
            });
        }
    }
    pub fn layout(&mut self) {
        self.keys.clear();
        let utility = matches!(self.options.purpose, Purpose::Terminal | Purpose::Code);
        let start = if !utility {
            0
        } else if self.class() == KeyboardClass::Large {
            self.height / 6
        } else {
            34
        };
        if utility {
            let specs = [
                ("Esc", Action::Navigation(Key::Escape)),
                ("Tab", Action::Navigation(Key::Tab)),
                ("Ctrl", Action::Modifier(Mods::CTRL)),
                ("Alt", Action::Modifier(Mods::ALT)),
                ("Cmd", Action::Modifier(Mods::SUPER)),
                ("<", Action::Navigation(Key::Left)),
                ("v", Action::Navigation(Key::Down)),
                ("^", Action::Navigation(Key::Up)),
                (">", Action::Navigation(Key::Right)),
            ];
            self.row(
                0,
                start,
                0,
                self.width,
                &specs
                    .into_iter()
                    .map(|(s, a)| (s.to_string(), a, 1))
                    .collect::<Vec<_>>(),
            );
        }
        let split = self.width > self.screen_height;
        let row_h = (self.height - start) / 4;
        let enter = match self.options.action {
            EnterAction::Newline => "Return",
            EnterAction::Done => "Done",
            EnterAction::Next => "Next",
            EnterAction::Search => "Search",
            EnterAction::Send => "Send",
            EnterAction::Go => "Go",
        };
        let labels = if self.symbols {
            if self.mods.has(Mods::SHIFT) {
                ["!@#$%^&*()", "[]{}<>\\|~`", "+-=_/:;\""]
            } else {
                ["1234567890", "@#$%&*()_\"", ",-+/;:!?"]
            }
        } else if matches!(self.options.purpose, Purpose::Number | Purpose::Phone) {
            ["1234567890", "+-.(),%/*", "#;:=!?@_"]
        } else {
            ["qwertyuiop", "asdfghjkl", "zxcvbnm"]
        };
        let extra = match self.options.purpose {
            Purpose::Email => '@',
            Purpose::Url => '/',
            _ => '\'',
        };
        let shifted = self.mods.has(Mods::SHIFT) || self.caps;
        let chars = |s: &str| {
            s.chars()
                .map(|c| {
                    let c = if shifted { c.to_ascii_uppercase() } else { c };
                    (c.to_string(), Action::Character(c), 10)
                })
                .collect::<Vec<_>>()
        };
        if self.class() != KeyboardClass::Large {
            self.phone_layout(start, labels, extra, enter);
        } else if !split {
            self.row(start, row_h, 0, self.width, &chars(labels[0]));
            self.row(
                start + row_h,
                row_h,
                self.width / 20,
                self.width * 9 / 10,
                &chars(labels[1]),
            );
            let mut row = alloc::vec![("Shift".into(), Action::Modifier(Mods::SHIFT), 15)];
            row.extend(chars(labels[2]));
            row.push(("Bksp".into(), Action::Erase, 15));
            self.row(start + row_h * 2, row_h, 0, self.width, &row);
            self.row(
                start + row_h * 3,
                self.height - start - row_h * 3,
                0,
                self.width,
                &[
                    (
                        if self.symbols { "ABC" } else { "123" }.into(),
                        Action::Symbols,
                        12,
                    ),
                    (extra.to_string(), Action::Character(extra), 8),
                    ("Space".into(), Action::Character(' '), 38),
                    (".".into(), Action::Character('.'), 8),
                    (enter.into(), Action::Enter, 18),
                    ("Hide".into(), Action::Hide, 12),
                ],
            );
        } else {
            let gap = (self.width / 8).min(140);
            let half = (self.width - gap) / 2;
            let right = self.width - half;
            for (row, label) in labels.iter().enumerate() {
                let cs = chars(label);
                let cut = if row < 2 {
                    5.min(cs.len())
                } else {
                    4.min(cs.len())
                };
                let mut left = cs[..cut].to_vec();
                let mut r = cs[cut..].to_vec();
                if row == 1 {
                    r.push(("Bksp".into(), Action::Erase, 15));
                }
                if row == 2 {
                    left.insert(0, ("Shift".into(), Action::Modifier(Mods::SHIFT), 15));
                    r.push((enter.into(), Action::Enter, 18));
                }
                self.row(start + row_h * row as u32, row_h, 0, half, &left);
                self.row(start + row_h * row as u32, row_h, right, half, &r);
            }
            self.row(
                start + row_h * 3,
                self.height - start - row_h * 3,
                0,
                half,
                &[
                    (
                        if self.symbols { "ABC" } else { "123" }.into(),
                        Action::Symbols,
                        12,
                    ),
                    (extra.to_string(), Action::Character(extra), 8),
                    ("Space".into(), Action::Character(' '), 35),
                ],
            );
            self.row(
                start + row_h * 3,
                self.height - start - row_h * 3,
                right,
                half,
                &[
                    ("Space".into(), Action::Character(' '), 35),
                    (".".into(), Action::Character('.'), 8),
                    ("Hide".into(), Action::Hide, 12),
                ],
            );
        }
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        // Gutters belong to their closest key, while the split gap never generates a letter.
        self.keys.iter().position(|k| k.cell.contains(x, y))
    }
    pub fn down(&mut self, id: u64, x: i32, y: i32, now: u64) -> Vec<Output> {
        if self.contacts.len() >= 16 || self.contacts.iter().any(|c| c.id == id) {
            return Vec::new();
        }
        if let Some(key) = self.hit(x, y) {
            if let Action::Modifier(m) = self.keys[key].action {
                if m == Mods::SHIFT
                    && now.saturating_sub(self.last_shift) < 350_000_000
                    && self.last_shift != 0
                {
                    self.caps = !self.caps;
                    self.mods.0 &= !Mods::SHIFT;
                } else {
                    self.mods.0 ^= m;
                }
                if m == Mods::SHIFT {
                    self.last_shift = now;
                }
                self.layout();
            }
            self.contacts.push(Contact {
                id,
                key,
                origin: self.keys[key].action,
                started: now,
                repeated: false,
            });
        }
        Vec::new()
    }
    pub fn motion(&mut self, id: u64, x: i32, y: i32) {
        let hit = self.hit(x, y);
        if let Some(c) = self.contacts.iter_mut().find(|c| c.id == id) {
            c.key = hit.unwrap_or(usize::MAX)
        }
    }
    pub fn cancel_contact(&mut self, id: u64) {
        if let Some(c) = self.contacts.iter().find(|c| c.id == id)
            && let Action::Modifier(m) = c.origin
        {
            self.mods.0 &= !m;
        }
        self.contacts.retain(|c| c.id != id);
        self.layout();
    }
    pub fn up(&mut self, id: u64, x: i32, y: i32, now: u64) -> Vec<Output> {
        let Some(at) = self.contacts.iter().position(|c| c.id == id) else {
            return Vec::new();
        };
        let contact = self.contacts.remove(at);
        let Some(key) = self.hit(x, y) else {
            if let Action::Modifier(m) = contact.origin {
                self.mods.0 &= !m;
                self.layout();
            }
            return Vec::new();
        };
        // Release carries the final position even if a slow channel coalesced its last motion.
        if contact.repeated {
            if let Action::Modifier(m) = contact.origin {
                self.mods.0 &= !m;
                self.layout();
            }
            return Vec::new();
        }
        self.activate(key, now.saturating_sub(contact.started) >= 450_000_000)
    }
    pub fn next_repeat(&self) -> Option<u64> {
        self.contacts
            .iter()
            .filter(|c| {
                self.keys.get(c.key).is_some_and(|k| {
                    matches!(
                        k.action,
                        Action::Erase
                            | Action::Navigation(Key::Left | Key::Right | Key::Up | Key::Down)
                    )
                })
            })
            .map(|c| c.started.saturating_add(500_000_000))
            .min()
    }
    pub fn repeat(&mut self, now: u64) -> Vec<Output> {
        let repeat = self.contacts.iter_mut().find(|c| {
            self.keys.get(c.key).is_some_and(|k| {
                matches!(
                    k.action,
                    Action::Erase
                        | Action::Navigation(Key::Left | Key::Right | Key::Up | Key::Down)
                )
            }) && now.saturating_sub(c.started) >= 500_000_000
        });
        if let Some(c) = repeat {
            c.started = now.saturating_sub(450_000_000);
            c.repeated = true;
            let key = c.key;
            self.activate(key, false)
        } else {
            Vec::new()
        }
    }
    fn activate(&mut self, key: usize, long: bool) -> Vec<Output> {
        let action = self.keys[key].action;
        let mut out = Vec::new();
        match action {
            Action::Character(mut c) => {
                if self.mods.shortcut() || self.mods.has(Mods::ALT) {
                    out.push(Output::Edit(EditCommand::Key {
                        key: Key::Character(c),
                        mods: self.mods,
                    }));
                } else {
                    if long {
                        c = accent(c);
                    }
                    out.push(Output::Edit(EditCommand::Commit(c.to_string())));
                }

                let held = self
                    .contacts
                    .iter()
                    .filter_map(|c| self.keys.get(c.key))
                    .fold(0, |m, k| {
                        m | if let Action::Modifier(m) = k.action {
                            m
                        } else {
                            0
                        }
                    });
                for c in &mut self.contacts {
                    if self
                        .keys
                        .get(c.key)
                        .is_some_and(|k| matches!(k.action, Action::Modifier(_)))
                    {
                        c.repeated = true;
                    }
                }
                self.mods.0 &= held;
                self.layout();
            }
            Action::Erase => out.push(Output::Edit(EditCommand::Key {
                key: Key::Backspace,
                mods: self.mods,
            })),
            Action::Navigation(key) => out.push(Output::Edit(EditCommand::Key {
                key,
                mods: self.mods,
            })),
            Action::Enter => {
                if self.options.action_enabled {
                    out.push(Output::Edit(
                        if self.mods.has(Mods::SHIFT) && self.options.multiline {
                            EditCommand::Commit("\n".into())
                        } else {
                            EditCommand::Action
                        },
                    ));
                }
            }
            Action::Hide => {
                self.cancel();
                out.push(Output::Hide)
            }
            Action::Symbols => {
                self.cancel();
                self.symbols = !self.symbols;
                self.layout()
            }

            Action::Modifier(_) => {}
        }
        out
    }
    pub fn paint(&self, canvas: &mut Canvas) {
        canvas.fill(canvas.bounds(), Theme::PANEL);
        for (i, key) in self.keys.iter().enumerate() {
            let held = self.contacts.iter().any(|c| c.key == i);
            let latched = match key.action {
                Action::Modifier(m) => self.mods.has(m) || (m == Mods::SHIFT && self.caps),
                _ => false,
            };
            if self.class() != KeyboardClass::Large {
                self.paint_phone_key(canvas, key, held, latched);
                continue;
            }
            bevel(
                canvas,
                key.rect,
                if latched { Theme::TAB } else { Theme::FACE },
                held || latched,
            );
            let w = char_w() as u32 * key.label.len() as u32;
            let scale = if self.width >= 600 && key.rect.w >= w * 2 + 8 && key.rect.h >= 36 {
                2
            } else {
                1
            };
            let mut label = Canvas::new(w.max(1), 16).unwrap();
            label.fill(
                label.bounds(),
                if latched { Theme::TAB } else { Theme::FACE },
            );
            let bounds = label.bounds();
            label.text(0, 0, &key.label, Theme::INK, bounds);
            let x = key.rect.x + (key.rect.w as i32 - w as i32 * scale as i32) / 2;
            let y = key.rect.y + (key.rect.h as i32 - 16 * scale as i32) / 2;
            for py in 0..16 {
                for px in 0..w {
                    let color = label.pixels()[(py * w + px) as usize];
                    canvas.fill(
                        Rect::new(
                            x + (px * scale) as i32,
                            y + (py * scale) as i32,
                            scale,
                            scale,
                        )
                        .intersect(key.rect),
                        color,
                    );
                }
            }
        }
    }
}
fn accent(c: char) -> char {
    match c {
        'a' => 'á',
        'e' => 'é',
        'i' => 'í',
        'o' => 'ó',
        'u' => 'ú',
        'y' => 'ý',
        'n' => 'ñ',
        'c' => 'ç',
        'A' => 'Á',
        'E' => 'É',
        'I' => 'Í',
        'O' => 'Ó',
        'U' => 'Ú',
        'Y' => 'Ý',
        'N' => 'Ñ',
        'C' => 'Ç',
        _ => c,
    }
}
