//! Choices the user marks.
use super::label::Text;
use crate::{
    Action, Cx, Dir, Event, Handled, InputEvent, Item, PaintCx, Proposal, Rect, Role, Semantics, Size,
    State, Widget,
};
use alloc::{string::String, vec, vec::Vec};
use oscar_text::{TextLayout, clean};

/// The box's size, and the room between it and its words.
const MARK: u32 = 13;
const GAP: u32 = 6;
const PAD: u32 = 2;
/// How far the dotted line around focused words stands off from them.
const RING: u32 = 3;
/// How much smaller a detail line's text is than the label's.
const SMALLER: u32 = 2;

/// Words beside a mark, wrapped to the room they have. A new width costs no shaping.
struct Words {
    source: Text,
    small: bool,
    shown: String,
    layout: Option<TextLayout>,
    width: Option<u32>,
}
impl Words {
    fn new(source: Text, small: bool) -> Self {
        Self {
            source,
            small,
            shown: String::new(),
            layout: None,
            width: None,
        }
    }
    fn lay_out(&mut self, cx: &mut Cx, width: Option<u32>) {
        let width = width.map(|w| cx.to_physical(w));
        if let Some(layout) = &mut self.layout {
            if self.width != width {
                layout.rewrap(width);
                self.width = width;
            }
            return;
        }
        let size = cx.theme().text_size - if self.small { SMALLER } else { 0 };
        let (text, style) = match &self.source {
            Text::Message(message) => {
                self.shown = cx.format(message);
                cx.interface_text(size)
            }
            Text::Plain(plain) => {
                self.shown = String::from(clean::display(plain));
                cx.content_text(size)
            }
        };
        self.layout = Some(text.layout(&self.shown, &style, width));
        self.width = width;
    }
    fn height(&self, scale: u32) -> u32 {
        self.layout.as_ref().map_or(0, |l| l.height().div_ceil(scale))
    }
    fn width(&self, scale: u32) -> u32 {
        self.layout.as_ref().map_or(0, |l| l.width().div_ceil(scale))
    }
    /// Draws them next to a mark, in `room` beginning at `x`. Words that read the other way from the
    /// window keep to the mark's side instead of the far end of their room.
    fn paint(&self, cx: &mut PaintCx, rtl: bool, x: i32, y: i32, room: u32, color: u32) {
        let Some(layout) = &self.layout else {
            return;
        };
        let slack = room.saturating_sub(layout.width().div_ceil(cx.scale())) as i32;
        let at = match (layout.is_rtl(), rtl) {
            (true, false) => x - slack,
            (false, true) => x + slack,
            _ => x,
        };
        cx.text(layout, at, y, color);
    }
}

/// How far the mark sits below the top of its words, so that it stands on their first line.
fn mark_drop(words: &Words, scale: u32) -> u32 {
    let baseline = words.layout.as_ref().map_or(0, |l| l.baseline()).max(0) as u32;
    (baseline.div_ceil(scale) + 2).saturating_sub(MARK)
}

/// A square that can hold a check mark, or the line that says it's mixed.
fn draw_box(cx: &mut PaintCx, x: i32, y: i32, pressed: bool, check: Check) {
    let ground = match (cx.enabled(), pressed) {
        (true, false) => cx.theme().paper,
        (true, true) => cx.theme().panel,
        (false, _) => cx.theme().face,
    };
    cx.bevel(Rect::new(x, y, MARK, MARK), ground, true);
    let ink = cx.ink();
    match check {
        Check::Off => {}
        Check::Mixed => cx.fill(Rect::new(x + 3, y + 5, 7, 3), ink),
        Check::On => draw_check(cx, x + 3, y + 3, ink),
    }
}

/// A check mark, seven pixels wide and six tall. A check mark doesn't mirror.
pub(super) fn draw_check(cx: &mut PaintCx, x: i32, y: i32, color: u32) {
    for (at, top) in [2, 3, 4, 3, 2, 1, 0].into_iter().enumerate() {
        cx.fill(Rect::new(x + at as i32, y + top, 1, 2), color);
    }
}

/// The dot of a chosen radio button or menu item, five pixels across.
pub(super) fn draw_dot(cx: &mut PaintCx, x: i32, y: i32, color: u32) {
    for (row, inset) in [1, 0, 0, 0, 1].into_iter().enumerate() {
        cx.fill(Rect::new(x + inset, y + row as i32, 5 - inset as u32 * 2, 1), color);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Off,
    On,
    Mixed,
}

/// A box the user checks or clears with a click or Space, with a label and perhaps a line of detail
/// beneath it, all of which take the click. Each change the user makes emits `Event::Changed`.
pub struct Checkbox {
    label: Words,
    detail: Option<Words>,
    check: Check,
    pressed: bool,
    rtl: bool,
}
impl Checkbox {
    /// The program's own words, or with a `String` someone else's.
    pub fn new(label: impl Into<Text>) -> Self {
        Self {
            label: Words::new(label.into(), false),
            detail: None,
            check: Check::Off,
            pressed: false,
            rtl: false,
        }
    }
    /// A quieter line beneath the label.
    pub fn detail(mut self, detail: impl Into<Text>) -> Self {
        self.detail = Some(Words::new(detail.into(), true));
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.set_checked(checked);
        self
    }
    /// Says whether it's checked. Call through `Ui::update`. No event follows, so a program's own
    /// change can't come back to it as the user's.
    pub fn set_checked(&mut self, checked: bool) {
        self.check = if checked { Check::On } else { Check::Off };
    }
    /// Shows it as neither, as when it stands for several things and only some are on. Call through
    /// `Ui::update`. The user's next click checks it.
    pub fn set_mixed(&mut self) {
        self.check = Check::Mixed;
    }
    pub fn is_checked(&self) -> bool {
        self.check == Check::On
    }
    pub fn is_mixed(&self) -> bool {
        self.check == Check::Mixed
    }
    fn toggle(&mut self, cx: &mut Cx) {
        self.check = if self.check == Check::On { Check::Off } else { Check::On };
        let id = cx.id();
        cx.emit(Event::Changed(id));
        cx.repaint();
    }
    fn lay_out(&mut self, cx: &mut Cx, width: Option<u32>) {
        let room = width.map(|w| w.saturating_sub(MARK + GAP));
        self.label.lay_out(cx, room);
        if let Some(detail) = &mut self.detail {
            detail.lay_out(cx, room);
        }
    }
}
impl Widget for Checkbox {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        self.lay_out(cx, proposal.width);
        let scale = cx.scale();
        let detail = self.detail.as_ref();
        let wide = self.label.width(scale).max(detail.map_or(0, |d| d.width(scale)));
        let words = self.label.height(scale) + detail.map_or(0, |d| d.height(scale));
        Size {
            width: MARK + GAP + wide,
            height: words.max(mark_drop(&self.label, scale) + MARK) + PAD * 2,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // Words that read from the right need the final width to start from.
        self.lay_out(cx, Some(size.width));
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let scale = cx.scale();
        let room = w.saturating_sub(MARK + GAP);
        let (mark_x, words_x) = if self.rtl {
            (w as i32 - MARK as i32, 0)
        } else {
            (0, (MARK + GAP) as i32)
        };
        let top = PAD as i32;
        draw_box(cx, mark_x, top + mark_drop(&self.label, scale) as i32, self.pressed, self.check);
        let ink = cx.ink();
        self.label.paint(cx, self.rtl, words_x, top, room, ink);
        if let Some(detail) = &self.detail {
            let quiet = cx.theme().disabled_ink;
            let below = top + self.label.height(scale) as i32;
            detail.paint(cx, self.rtl, words_x, below, room, quiet);
        }
        if cx.focused() {
            let wide = self.label.width(scale).max(self.detail.as_ref().map_or(0, |d| d.width(scale)));
            let wide = wide.min(room) + RING * 2;
            let x = if self.rtl { room as i32 + RING as i32 - wide as i32 } else { words_x - RING as i32 };
            cx.focus_ring(Rect::new(x, 0, wide, h));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let size = cx.size();
        let within = |x: i32, y: i32| x >= 0 && y >= 0 && (x as u32) < size.width && (y as u32) < size.height;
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
            InputEvent::PointerUp { x, y } => {
                let was = core::mem::replace(&mut self.pressed, false);
                cx.release_pointer();
                cx.repaint();
                if was && within(x, y) {
                    self.toggle(cx);
                }
                Handled::Yes
            }
            InputEvent::Text(" ") => {
                self.toggle(cx);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn baseline(&self) -> Option<i32> {
        self.label.layout.as_ref().map(|l| l.baseline() + PAD as i32)
    }
    fn semantics(&self) -> Semantics {
        let items = match &self.detail {
            Some(detail) => vec![Item {
                role: Role::Label,
                name: detail.shown.clone(),
                enabled: true,
                ..Item::default()
            }],
            None => Vec::new(),
        };
        Semantics {
            role: Role::Checkbox,
            name: self.label.shown.clone(),
            value: String::from(match self.check {
                Check::Off => "off",
                Check::On => "on",
                Check::Mixed => "mixed",
            }),
            state: State {
                checked: self.check == Check::On,
                mixed: self.check == Check::Mixed,
                ..State::default()
            },
            items,
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            self.toggle(cx);
        }
    }
}
