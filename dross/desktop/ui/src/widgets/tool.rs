//! A toolbar's parts: small buttons with pictures on them, and the line between groups of them.
use super::label::Text;
use crate::{
    Action, Cx, Event, Handled, InputEvent, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::string::String;

const SIZE: u32 = 22;

/// A 16 × 16 picture in one color, a row to a number, the leftmost pixel in the top bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon(pub [u16; 16]);

/// Draws an icon with its corner at a logical position, turned around if `mirrored`, within `room`, a logical
/// rectangle: at a fractional scale it's drawn at a whole one, as [`PaintCx::art`] says.
pub(super) fn draw_icon(cx: &mut PaintCx, icon: &Icon, left: i32, top: i32, room: Rect, color: u32, mirrored: bool) {
    let art = cx.art(left, top, 16, 16, room);
    for (y, row) in icon.0.iter().enumerate() {
        let mut bits = if mirrored { row.reverse_bits() } else { *row };
        let mut x = 0;
        while bits != 0 {
            let skip = bits.leading_zeros() as i32;
            bits <<= skip;
            x += skip;
            let run = bits.leading_ones();
            cx.fill_art(art, Rect::new(x, y as i32, run, 1), color);
            bits = bits.checked_shl(run).unwrap_or(0);
            x += run as i32;
        }
    }
}

/// A small square button with a picture, which says what it is when the pointer rests on it. It never
/// takes the keyboard from what's being edited, so the program must offer each one's action some other
/// way too, as a menu item does.
pub struct ToolButton {
    icon: Icon,
    label: Msg,
    name: String,
    shortcut: Option<Text>,
    tip: String,
    on: bool,
    pressed: bool,
    mirrors: bool,
    rtl: bool,
}
impl ToolButton {
    /// `label` names it for tests and assistive technology.
    pub fn new(icon: Icon, label: Msg) -> Self {
        Self {
            icon,
            label,
            name: String::new(),
            shortcut: None,
            tip: String::new(),
            on: false,
            pressed: false,
            mirrors: false,
            rtl: false,
        }
    }
    /// Turns the picture around in a right-to-left language, as an arrow must and a check mark must not.
    pub fn mirrors(mut self) -> Self {
        self.mirrors = true;
        self
    }
    /// Shown in its tooltip, as `primary_shortcut` says it or in any other words. The program handles
    /// the keys.
    pub fn shortcut(mut self, shortcut: impl Into<Text>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }
    /// Shows it pressed in, as a toggle that's on. Call through `Ui::update`.
    pub fn set_on(&mut self, on: bool) {
        self.on = on;
    }
    pub fn is_on(&self) -> bool {
        self.on
    }
}
impl Widget for ToolButton {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        self.rtl = cx.direction() == crate::Dir::Rtl;
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
            self.tip = self.name.clone();
            if let Some(shortcut) = &self.shortcut {
                self.tip.push_str("  ");
                self.tip.push_str(&super::menu::shortcut_words(cx, shortcut));
            }
        }
        Size {
            width: SIZE,
            height: SIZE,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let down = self.on || self.pressed;
        let face = if self.on && !self.pressed {
            cx.theme().panel
        } else {
            cx.theme().face
        };
        cx.bevel(Rect::new(0, 0, w, h), face, down);
        let ink = cx.ink();
        let shift = i32::from(down);
        let (left, top) = ((w as i32 - 16) / 2 + shift, (h as i32 - 16) / 2 + shift);
        // Pressed, the room moves with the icon, so that it's drawn the same size.
        let room = Rect::new(1 + shift, 1 + shift, w.saturating_sub(2), h.saturating_sub(2));
        draw_icon(cx, &self.icon, left, top, room, ink, self.mirrors && self.rtl);
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let size = cx.size();
        let within = |x: i32, y: i32| {
            x >= 0 && y >= 0 && (x as u32) < size.width && (y as u32) < size.height
        };
        match *event {
            InputEvent::PointerDown { .. } => {
                self.pressed = true;
                cx.capture_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } => {
                if cx.has_capture() && self.pressed != within(x, y) {
                    self.pressed = within(x, y);
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerCancel => {
                self.pressed = false;
                cx.release_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerUp { x, y } => {
                let was = core::mem::replace(&mut self.pressed, false);
                cx.release_pointer();
                cx.repaint();
                if was && within(x, y) {
                    let id = cx.id();
                    cx.emit(Event::Activated(id));
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn tooltip(&self) -> Option<&str> {
        Some(&self.tip)
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Button,
            name: self.name.clone(),
            value: String::from(if self.on { "on" } else { "" }),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            let id = cx.id();
            cx.emit(Event::Activated(id));
        }
    }
}

/// A short upright line between groups of controls in a row.
#[derive(Default)]
pub struct Separator;
impl Separator {
    pub fn new() -> Self {
        Self
    }
}
impl Widget for Separator {
    fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
        Size {
            width: 2,
            height: SIZE - 4,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let h = cx.height();
        let (shadow, light) = (cx.theme().shadow, cx.theme().light);
        // Each side as wide as a line, whatever the scale.
        let r = cx.physical_rect(Rect::new(0, 0, 2, h));
        let line = cx.scale().line().min(r.w);
        let side = |x: i32| oscar_text::Bounds { x, y: r.y, width: line, height: r.h };
        cx.fill_physical(0, 0, side(r.x), shadow);
        cx.fill_physical(0, 0, side(r.x + r.w as i32 - line as i32), light);
    }
}
