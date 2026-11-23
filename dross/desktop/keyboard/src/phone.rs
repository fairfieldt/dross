//! Thumb keyboard. Each face is inset in a cell, and gutters still accept touches.
use super::*;

type Item = (String, Action, u32);
fn key(name: &str, action: Action, width: u32) -> Item {
    (name.into(), action, width)
}
fn character(c: char, width: u32) -> Item {
    (c.to_string(), Action::Character(c), width)
}

impl Keyboard {
    pub(super) fn phone_layout(&mut self, start: u32, labels: [&str; 3], extra: char, enter: &str) {
        let landscape = self.class() == KeyboardClass::Landscape;
        let top = start + 4;
        let pitch = (self.height - top) / 4;
        let width = self.width;
        let number = matches!(self.options.purpose, Purpose::Number | Purpose::Phone);
        let shifted = self.mods.has(Mods::SHIFT) || self.caps;
        let characters = |s: &str| {
            s.chars()
                .map(|c| character(if shifted { c.to_ascii_uppercase() } else { c }, 36))
                .collect::<Vec<_>>()
        };
        let shift = key("Shift", Action::Modifier(Mods::SHIFT), 54);
        let erase = key("Bksp", Action::Erase, 54);
        let submit = key(enter, Action::Enter, 66);
        let symbols = key(
            if self.symbols { "ABC" } else { "123" },
            Action::Symbols,
            50,
        );
        let row_start = self.keys.len();
        if number {
            let phone = self.options.purpose == Purpose::Phone;
            let pad = if landscape { width.min(320) } else { width };
            for (i, (digits, side)) in [
                ("123", erase),
                ("456", character(if phone { '#' } else { '-' }, 1)),
                ("789", character(if phone { '*' } else { '.' }, 1)),
                ("", submit),
            ]
            .into_iter()
            .enumerate()
            {
                let mut items = if i < 3 {
                    characters(digits)
                } else {
                    alloc::vec![
                        character(if phone { '+' } else { ',' }, 36),
                        character('0', 72)
                    ]
                };
                items.push((side.0, side.1, 36));
                self.row(top + pitch * i as u32, pitch, width - pad, pad, &items);
            }
        } else if landscape {
            let half = width.min(400) / 2;
            for (i, label) in labels.iter().enumerate() {
                let chars = characters(label);
                let cut = (if i == 2 { 4 } else { 5 }).min(chars.len());
                let mut left = chars[..cut].to_vec();
                let mut right = chars[cut..].to_vec();
                if i == 1 {
                    right.push((erase.0.clone(), erase.1, 36));
                }
                if i == 2 {
                    left.insert(0, (shift.0.clone(), shift.1, 36));
                    right.push((submit.0.clone(), submit.1, 72));
                }
                self.row(top + pitch * i as u32, pitch, 0, half, &left);
                self.row(top + pitch * i as u32, pitch, width - half, half, &right);
            }
            self.row(
                top + 3 * pitch,
                pitch,
                0,
                half,
                &[symbols, character(',', 36), character(' ', 90)],
            );
            self.row(
                top + 3 * pitch,
                pitch,
                width - half,
                half,
                &[character(' ', 72), character(extra, 36), character('.', 36)],
            );
        } else {
            self.row(top, pitch, 0, width, &characters(labels[0]));
            let first = self.keys.len();
            let pad = width / 20;
            self.row(
                top + pitch,
                pitch,
                pad,
                width - 2 * pad,
                &characters(labels[1]),
            );
            self.keys[first].cell.x = 0;
            self.keys[first].cell.w += pad;
            self.keys.last_mut().unwrap().cell.w += pad;
            let mut middle = alloc::vec![shift];
            middle.extend(characters(labels[2]));
            middle.push(erase);
            self.row(top + 2 * pitch, pitch, 0, width, &middle);
            self.row(
                top + 3 * pitch,
                pitch,
                0,
                width,
                &[
                    symbols,
                    character(',', 32),
                    character(' ', 148),
                    character(extra, 32),
                    character('.', 32),
                    submit,
                ],
            );
        }
        for cap in &mut self.keys[row_start..] {
            if cap.cell.y == top as i32 {
                cap.cell.y -= 4;
                cap.cell.h += 4;
            }
            cap.rect.y += 1;
            cap.rect.h = cap.rect.h.saturating_sub(2);
        }
    }

    pub(super) fn paint_phone_key(
        &self,
        canvas: &mut Canvas,
        cap: &KeyCap,
        held: bool,
        latched: bool,
    ) {
        let face = match cap.action {
            Action::Enter if self.options.action != EnterAction::Newline => Theme::TAB,
            _ if latched => Theme::TAB,
            Action::Character(_) => Theme::FACE,
            _ => Theme::PANEL,
        };
        bevel(canvas, cap.rect, face, held || latched);
        let label = match cap.action {
            Action::Character(' ') => return,
            Action::Modifier(Mods::SHIFT) => "⇧",
            Action::Erase => "⌫",
            Action::Enter if self.options.action == EnterAction::Newline => {
                let cx = cap.rect.x + cap.rect.w as i32 / 2;
                let cy = cap.rect.y + cap.rect.h as i32 / 2;
                canvas.fill(Rect::new(cx + 6, cy - 7, 2, 10), Theme::INK);
                canvas.fill(Rect::new(cx - 6, cy + 1, 14, 2), Theme::INK);
                for i in 0..5 {
                    canvas.fill(Rect::new(cx - 7 + i, cy + 1 - i, 2, 2), Theme::INK);
                    canvas.fill(Rect::new(cx - 7 + i, cy + 1 + i, 2, 2), Theme::INK);
                }
                return;
            }
            _ => &cap.label,
        };
        if let Some(&(w, h, at)) = masks::lookup(label) {
            let x = cap.rect.x + (cap.rect.w as i32 - w as i32) / 2;
            let y = cap.rect.y + (cap.rect.h as i32 - h as i32) / 2;
            canvas.mask(
                x,
                y,
                w,
                h,
                &masks::DATA[at..at + (w * h) as usize],
                Theme::INK,
                cap.rect,
            );
        }
    }
}

mod masks {
    include!(concat!(env!("OUT_DIR"), "/labels.rs"));
}
