//! A value chosen along a line.
use crate::{Action, Cx, Dir, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget};
use alloc::{format, string::String};

const HEIGHT: u32 = 18;
const TRACK: u32 = 4;
const THUMB: u32 = 10;
/// How wide it is if nothing says, and how many steps Page Up and Page Down go.
const NATURAL_WIDTH: u32 = 160;
const PAGE: i64 = 10;

/// A whole number between two others, with a thumb to drag. The value goes up the way the window
/// reads. Arrow keys move as they point, and Up always goes up. Each change the user makes emits
/// `Event::Changed`.
pub struct Slider {
    label: Msg,
    name: String,
    min: i64,
    max: i64,
    step: i64,
    value: i64,
    rtl: bool,
}
impl Slider {
    /// `label` names it for tests and assistive technology.
    pub fn new(label: Msg, min: i64, max: i64) -> Self {
        Self {
            label,
            name: String::new(),
            min,
            max: max.max(min),
            step: 1,
            value: min,
            rtl: false,
        }
    }
    /// How far a key moves it, and what the value keeps to a multiple of, counting from the least.
    pub fn step(mut self, step: i64) -> Self {
        self.step = step.max(1);
        self
    }
    pub fn with_value(mut self, value: i64) -> Self {
        self.set_value(value);
        self
    }
    /// Sets the value, to the nearest it can be. Call through `Ui::update`. No event follows.
    pub fn set_value(&mut self, value: i64) {
        self.value = self.snapped(value);
    }
    pub fn value(&self) -> i64 {
        self.value
    }
    fn snapped(&self, value: i64) -> i64 {
        let value = value.clamp(self.min, self.max) as i128;
        let (min, step) = (self.min as i128, self.step as i128);
        let steps = (value - min + step / 2) / step;
        (min + steps * step).min(self.max as i128) as i64
    }
    fn change(&mut self, cx: &mut Cx, value: i64) {
        let value = self.snapped(value);
        if value != self.value {
            self.value = value;
            let id = cx.id();
            cx.emit(Event::Changed(id));
            cx.repaint();
        }
    }
    /// How far the thumb can go.
    fn travel(width: u32) -> i128 {
        width.saturating_sub(THUMB) as i128
    }
    /// Where the thumb starts, across the control.
    fn thumb_x(&self, width: u32) -> i32 {
        let span = (self.max as i128 - self.min as i128).max(1);
        let along = (self.value as i128 - self.min as i128) * Self::travel(width) / span;
        (if self.rtl { Self::travel(width) - along } else { along }) as i32
    }
    /// The value with the thumb's middle at this point across the control.
    fn value_at(&self, x: i32, width: u32) -> i64 {
        let travel = Self::travel(width).max(1);
        let along = (x as i128 - THUMB as i128 / 2).clamp(0, travel);
        let along = if self.rtl { travel - along } else { along };
        let span = self.max as i128 - self.min as i128;
        (self.min as i128 + (along * span + travel / 2) / travel) as i64
    }
}
impl Widget for Slider {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        Size {
            width: proposal.width.unwrap_or(NATURAL_WIDTH),
            height: HEIGHT,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (panel, face) = (cx.theme().panel, cx.theme().face);
        let track_y = (h as i32 - TRACK as i32) / 2;
        cx.bevel(Rect::new(THUMB as i32 / 2, track_y, w.saturating_sub(THUMB), TRACK), panel, true);
        let x = self.thumb_x(w);
        cx.bevel(Rect::new(x, 1, THUMB, h.saturating_sub(2)), face, false);
        if !cx.enabled() {
            let ink = cx.theme().disabled_ink;
            cx.fill(Rect::new(x + THUMB as i32 / 2, 4, 1, h.saturating_sub(8)), ink);
        }
        if cx.focused() {
            cx.focus_ring(Rect::new(0, 0, w, h));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let width = cx.size().width;
        match *event {
            InputEvent::PointerDown { x, .. } => {
                cx.capture_pointer();
                self.change(cx, self.value_at(x, width));
                Handled::Yes
            }
            InputEvent::PointerMove { x, .. } if cx.has_capture() => {
                self.change(cx, self.value_at(x, width));
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => {
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::Key { key, .. } => {
                let up = if self.rtl { Key::Left } else { Key::Right };
                let value = match key {
                    Key::Up => self.value.saturating_add(self.step),
                    Key::Down => self.value.saturating_sub(self.step),
                    Key::Left | Key::Right if key == up => self.value.saturating_add(self.step),
                    Key::Left | Key::Right => self.value.saturating_sub(self.step),
                    Key::PageUp => self.value.saturating_add(self.step.saturating_mul(PAGE)),
                    Key::PageDown => self.value.saturating_sub(self.step.saturating_mul(PAGE)),
                    Key::Home => self.min,
                    Key::End => self.max,
                    _ => return Handled::No,
                };
                self.change(cx, value);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Slider,
            name: self.name.clone(),
            value: format!("{}", self.value),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::SetValue(value) = action
            && let Ok(value) = value.parse::<i64>()
        {
            self.change(cx, value);
        }
    }
}
