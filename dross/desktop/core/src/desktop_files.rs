//! The user’s Desktop folder beneath the windows. The launcher owns the directory and
//! resolves an activation; windowd only holds filenames and paints the current listing.
use super::*;

const WIDTH: u32 = 100;
const HEIGHT: u32 = 80;
pub const LIMIT: usize = 128;

#[derive(Default)]
pub(super) struct Icons {
    entries: Vec<HomeApp>,
    pressed: Option<String>,
    pub open: Option<String>,
}
impl Icons {
    fn cells(&self, bounds: Rect) -> impl Iterator<Item = (Rect, &str, &str)> {
        let rows = (bounds.h.saturating_sub(desktop::TASKBAR_H) / HEIGHT).max(1);
        let count = ((bounds.w / WIDTH).max(1) * rows) as usize;
        let more = self.entries.len() > count;
        self.entries
            .iter()
            .take(count)
            .enumerate()
            .map(move |(index, entry)| {
                let rect = Rect::new(
                    (index as u32 / rows * WIDTH) as i32,
                    (index as u32 % rows * HEIGHT) as i32,
                    WIDTH,
                    HEIGHT,
                );
                if (more && index + 1 == count) || entry.command == "more" {
                    (rect, "more", "Desktop")
                } else {
                    (rect, entry.command.as_str(), entry.name.as_str())
                }
            })
    }
    pub fn paint(&self, c: &mut impl Painter) {
        for (r, kind, name) in self.cells(c.bounds()) {
            let x = r.x + (WIDTH as i32 - 32) / 2;
            let y = r.y + 4;
            if self.pressed.as_deref() == Some(if kind == "more" { "" } else { name }) {
                c.fill(r, Theme::TITLE);
            }
            if kind == "folder" || kind == "more" {
                c.fill(Rect::new(x + 1, y + 5, 13, 6), 0xc9953a);
                bevel(c, Rect::new(x, y + 10, 32, 19), 0xe0b854, false);
            } else {
                home::paint_command(
                    c,
                    if kind == "link" {
                        "application"
                    } else {
                        "notepad"
                    },
                    x,
                    y,
                    2,
                );
                if kind == "link" {
                    c.fill(Rect::new(x, y + 20, 13, 12), Theme::PAPER);
                    c.text(x + 1, y + 16, "↗", Theme::INK, r);
                }
            }
            let label = if kind == "link" {
                name.strip_suffix(".oscar-link").unwrap_or(name)
            } else {
                name
            };
            for (i, line) in label_lines(label, (WIDTH / crate::canvas::char_w() as u32) as usize)
                .iter()
                .enumerate()
            {
                let x = r.x
                    + (WIDTH as i32 - line.chars().count() as i32 * crate::canvas::char_w()) / 2;
                let y = y + 34 + i as i32 * crate::canvas::CHAR_H;
                c.text(x + 1, y + 1, line, Theme::INK, r);
                c.text(x, y, line, Theme::LIGHT, r);
            }
        }
    }
}
impl Server {
    pub fn set_desktop_files(&mut self, text: &str) {
        let entries: Vec<_> = text
            .lines()
            .filter_map(|line| {
                let (kind, name) = line.split_once('\t')?;
                (matches!(kind, "folder" | "file" | "link" | "more")
                    && !name.is_empty()
                    && name.len() <= 255
                    && !name.contains('/')
                    && !name.chars().any(char::is_control))
                .then(|| HomeApp {
                    command: kind.into(),
                    name: name.into(),
                })
            })
            .take(LIMIT + 1)
            .collect();
        if entries != self.desktop.files.entries {
            self.desktop.files.entries = entries;
            self.desktop.files.pressed = None;
            self.add_damage(self.screen.bounds());
        }
    }
    pub fn take_desktop_file(&mut self) -> Option<String> {
        self.desktop.files.open.take()
    }
    pub(super) fn desktop_file_pointer(
        &mut self,
        x: i32,
        y: i32,
        down: bool,
        out: &mut Vec<Delivery>,
    ) -> bool {
        if self.text_seat.mobile
            || self.drag.is_some()
            || self.resize.is_some()
            || self.capture.is_some()
            || self.popup_index().is_some()
            || !self.desktop.switcher.is_empty()
        {
            return false;
        }
        let pressed = self.desktop.files.pressed.is_some();
        if !pressed
            && (!down
                || self.down
                || y >= self.screen.height() as i32 - desktop::TASKBAR_H as i32
                || self
                    .windows
                    .iter()
                    .any(|w| w.frame().contains(x, y) || w.edges_at(x, y).is_some()))
        {
            return false;
        }
        let hit = self
            .desktop
            .files
            .cells(self.screen.bounds())
            .find(|(r, _, _)| r.contains(x, y))
            .map(|(_, kind, name)| {
                if kind == "more" {
                    String::new()
                } else {
                    String::from(name)
                }
            });
        if down && !self.down && hit.is_some() {
            self.dismiss_tray(out);
            self.desktop.panel_wanted = None;
            self.desktop.files.pressed = hit;
        } else if pressed && !down {
            let was = self.desktop.files.pressed.take();
            if was == hit && !self.windows.iter().any(|w| w.frame().contains(x, y)) {
                self.desktop.files.open = was;
            }
        } else if !pressed {
            return false;
        }
        self.down = down;
        self.add_damage(self.screen.bounds());
        true
    }
}
