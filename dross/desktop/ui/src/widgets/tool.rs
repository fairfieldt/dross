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

/// Ways of drawing an icon at a fractional scale, to compare them. Not for programs: only a comparison sheet sets this.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconArt {
    /// At the whole scale below, centered (the default).
    Whole = 0,
    /// Nearest-neighbour to the exact size.
    Nearest = 1,
    /// Each pixel of the exact size covered as much as the icon covers it, smoothed.
    Coverage = 2,
    /// Each icon pixel an edge-snapped rectangle, its edges a line wide and the gaps taking the slack.
    Snapped = 3,
    /// The same, with diagonal steps joined by a line-wide pixel, so that a slanted stroke has no gaps.
    SnappedJoined = 4,
}

static ICON_ART: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(IconArt::Whole as u8);

/// Draws every icon from now on this way, at fractional scales. Only for the comparison sheet.
#[doc(hidden)]
pub fn compare_icon_art(art: IconArt) {
    ICON_ART.store(art as u8, core::sync::atomic::Ordering::Relaxed);
}

/// Whether an icon pixel is set, `x` from the left.
fn icon_pixel(icon: &Icon, x: i32, y: i32, mirrored: bool) -> bool {
    if !(0..16).contains(&x) || !(0..16).contains(&y) {
        return false;
    }
    let row = icon.0[y as usize];
    let row = if mirrored { row.reverse_bits() } else { row };
    row & (0x8000 >> x) != 0
}

/// The fractional-scale ways of drawing an icon other than the default, over its 16 logical pixels' exact size.
fn draw_icon_exact(cx: &mut PaintCx, icon: &Icon, left: i32, top: i32, color: u32, mirrored: bool, art: IconArt) {
    let at = cx.physical_rect(Rect::new(left, top, 16, 16));
    let (w, h) = (at.w as i32, at.h as i32);
    match art {
        IconArt::Nearest | IconArt::Coverage => {
            let mut mask = alloc::vec![0u8; (w * h).max(0) as usize];
            const SAMPLES: i32 = 8;
            for ty in 0..h {
                for tx in 0..w {
                    let cover = if art == IconArt::Nearest {
                        let (sx, sy) = ((tx * 2 + 1) * 16 / (w * 2), (ty * 2 + 1) * 16 / (h * 2));
                        if icon_pixel(icon, sx, sy, mirrored) { 255 } else { 0 }
                    } else {
                        let mut hits = 0;
                        for my in 0..SAMPLES {
                            for mx in 0..SAMPLES {
                                let sx = (tx * SAMPLES + mx) * 16 / (w * SAMPLES);
                                let sy = (ty * SAMPLES + my) * 16 / (h * SAMPLES);
                                hits += i32::from(icon_pixel(icon, sx, sy, mirrored));
                            }
                        }
                        hits * 255 / (SAMPLES * SAMPLES)
                    };
                    mask[(ty * w + tx) as usize] = cover as u8;
                }
            }
            cx.mask(at.x, at.y, at.w, at.h, &mask, color);
        }
        IconArt::Snapped | IconArt::SnappedJoined => {
            let line = cx.scale().line() as i32;
            for y in 0..16 {
                for x in 0..16 {
                    if !icon_pixel(icon, x, y, mirrored) {
                        continue;
                    }
                    let cell = cx.physical_rect(Rect::new(left + x, top + y, 1, 1));
                    // Reaches the next pixel when that's set too, so that what's solid stays solid.
                    let right = if icon_pixel(icon, x + 1, y, mirrored) { cell.w as i32 } else { line };
                    let down = if icon_pixel(icon, x, y + 1, mirrored) { cell.h as i32 } else { line };
                    let bounds = oscar_text::Bounds { x: cell.x, y: cell.y, width: right as u32, height: down as u32 };
                    cx.fill_physical(0, 0, bounds, color);
                    if art != IconArt::SnappedJoined {
                        continue;
                    }
                    // A diagonal neighbour with nothing beside them both: steps of line-wide pixels between them.
                    for side in [-1, 1] {
                        let (nx, ny) = (x + side, y + 1);
                        if !icon_pixel(icon, nx, ny, mirrored)
                            || icon_pixel(icon, nx, y, mirrored)
                            || icon_pixel(icon, x, ny, mirrored)
                        {
                            continue;
                        }
                        let next = cx.physical_rect(Rect::new(left + nx, top + ny, 1, 1));
                        let (dx, dy) = (next.x - cell.x, next.y - cell.y);
                        let steps = dx.abs().max(dy.abs()) / line;
                        for step in 1..steps {
                            let at = |d: i32| (d * step * 2 + steps).div_euclid(steps * 2);
                            let bounds = oscar_text::Bounds {
                                x: cell.x + at(dx),
                                y: cell.y + at(dy),
                                width: line as u32,
                                height: line as u32,
                            };
                            cx.fill_physical(0, 0, bounds, color);
                        }
                    }
                }
            }
        }
        IconArt::Whole => {}
    }
}

/// Draws an icon with its corner at a logical position, turned around if `mirrored`, within `room`, a logical
/// rectangle: at a fractional scale it's drawn at a whole one, as [`PaintCx::art`] says.
pub(super) fn draw_icon(cx: &mut PaintCx, icon: &Icon, left: i32, top: i32, room: Rect, color: u32, mirrored: bool) {
    let chosen = match ICON_ART.load(core::sync::atomic::Ordering::Relaxed) {
        1 => IconArt::Nearest,
        2 => IconArt::Coverage,
        3 => IconArt::Snapped,
        4 => IconArt::SnappedJoined,
        _ => IconArt::Whole,
    };
    if chosen != IconArt::Whole && !cx.scale().is_whole() {
        return draw_icon_exact(cx, icon, left, top, color, mirrored, chosen);
    }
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
