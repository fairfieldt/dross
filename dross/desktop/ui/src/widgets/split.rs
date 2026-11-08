//! Two controls with a bar between them to drag, one above the other or side by side.
use crate::{
    Action, Container, Cursor, Cx, Dir, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::{format, string::String};

const BAR: u32 = 6;
const LEAST: u32 = 48;
/// How far an arrow key moves the bar.
const KEY_STEP: u32 = 16;

/// Two children, either of which can be hidden, and then the other has all the room. The user moves
/// the bar with the pointer or, once Tab reaches it, the arrow keys, and each move emits
/// `Event::Changed`. A program can read `position` to keep it as a setting.
pub struct Split {
    side_by_side: bool,
    /// The size the bar decides: the lower child's height, or the first child's width.
    kept: u32,
    least: u32,
    most: u32,
    shown: bool,
    /// Whether both children have room, so that there's a bar between them.
    both: bool,
    /// While dragging: how far past the bar's start the pointer took hold.
    drag: Option<i32>,
    label: Option<Msg>,
    name: String,
    /// The room it last had along the way the bar moves.
    total: u32,
    rtl: bool,
}
impl Split {
    /// Stacked. `lower` is the lower child's height until the user drags the bar.
    pub fn new(lower: u32) -> Self {
        Self {
            side_by_side: false,
            kept: lower,
            least: LEAST,
            most: u32::MAX,
            shown: true,
            both: true,
            drag: None,
            label: None,
            name: String::new(),
            total: 0,
            rtl: false,
        }
    }
    /// Side by side, the first child where the window starts reading. `first` is its width until the
    /// user drags the bar.
    pub fn side_by_side(first: u32) -> Self {
        Self {
            side_by_side: true,
            ..Self::new(first)
        }
    }
    /// The least and most the bar leaves the first child, or the lower one if stacked.
    pub fn limits(mut self, least: u32, most: u32) -> Self {
        self.least = least;
        self.most = most.max(least);
        self
    }
    /// What the bar is for, for tests and assistive technology.
    pub fn label(mut self, label: Msg) -> Self {
        self.label = Some(label);
        self
    }
    /// Shows or hides the second child. Call through `Ui::update`.
    pub fn show_lower(&mut self, shown: bool) {
        self.shown = shown;
    }
    pub fn lower_shown(&self) -> bool {
        self.shown
    }
    /// The first child's width, or the lower child's height if stacked.
    pub fn position(&self) -> u32 {
        if self.total == 0 { self.kept } else { self.kept_in(self.total) }
    }
    /// Moves the bar, as far as the limits and the room allow. Call through `Ui::update`. No event follows.
    pub fn set_position(&mut self, position: u32) {
        self.kept = position.clamp(self.least, self.most);
    }
    /// The size the bar leaves. The other side's share comes first if there's no room for both.
    fn kept_in(&self, total: u32) -> u32 {
        let most = total.saturating_sub(BAR + LEAST).max(self.least).min(self.most);
        self.kept.clamp(self.least.min(most), most)
    }
    /// Where the bar starts along the way it moves.
    fn bar_at(&self, total: u32) -> i32 {
        let kept = self.kept_in(total);
        if self.side_by_side && !self.rtl {
            kept as i32
        } else {
            total.saturating_sub(kept + BAR) as i32
        }
    }
    /// Puts the bar's start here, and says so if that moved it.
    fn move_bar(&mut self, cx: &mut Cx, total: u32, at: i32) {
        let before = self.kept_in(total);
        let wanted = if self.side_by_side && !self.rtl {
            at.max(0) as u32
        } else {
            (total as i32 - at - BAR as i32).max(0) as u32
        };
        self.kept = wanted;
        self.kept = self.kept_in(total);
        if self.kept != before {
            let id = cx.id();
            cx.emit(Event::Changed(id));
            cx.relayout();
            cx.repaint();
        }
    }
    fn total_of(&self, size: Size) -> u32 {
        if self.side_by_side { size.width } else { size.height }
    }
    /// The children that take room, and whether there's a bar between them.
    fn shown_children(&mut self, cx: &Cx) -> alloc::vec::Vec<u32> {
        let children = cx.shown_children();
        self.both = self.shown && children.len() == 2;
        children
    }
    fn arrange_side_by_side(&mut self, cx: &mut Cx, size: Size) {
        let children = self.shown_children(cx);
        let height = Some(size.height);
        let first_width = if self.both { self.kept_in(size.width) } else { size.width };
        let rest = size.width.saturating_sub(first_width + BAR);
        if let Some(first) = children.first() {
            let x = if self.rtl { (size.width - first_width) as i32 } else { 0 };
            cx.measure_child(*first, Proposal { width: Some(first_width), height });
            cx.place_child(*first, Rect::new(x, 0, first_width, size.height));
        }
        if let Some(second) = children.get(1) {
            if self.both {
                let x = if self.rtl { 0 } else { (first_width + BAR) as i32 };
                cx.measure_child(*second, Proposal { width: Some(rest), height });
                cx.place_child(*second, Rect::new(x, 0, rest, size.height));
            } else {
                cx.place_child(*second, Rect::new(size.width as i32, 0, 0, 0));
            }
        }
    }
}
impl Widget for Split {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        if let Some(label) = self.label.as_ref().filter(|_| self.name.is_empty()) {
            self.name = cx.format(label);
        }
        let children = self.shown_children(cx);
        if self.side_by_side {
            let width = proposal.width.unwrap_or(self.kept + BAR + LEAST);
            let first_width = if self.both { self.kept_in(width) } else { width };
            let height = proposal.height;
            let mut tall = 0;
            if let Some(first) = children.first() {
                tall = cx.measure_child(*first, Proposal { width: Some(first_width), height }).height;
            }
            if let Some(second) = children.get(1).filter(|_| self.both) {
                let rest = width.saturating_sub(first_width + BAR);
                tall = tall.max(cx.measure_child(*second, Proposal { width: Some(rest), height }).height);
            }
            return Size { width, height: height.unwrap_or(tall) };
        }
        let width = proposal.width.unwrap_or(0);
        let height = proposal.height.unwrap_or(LEAST * 2 + BAR);
        let lower = self.kept_in(height);
        let upper = if self.both { self.bar_at(height) as u32 } else { height };
        if let Some(first) = children.first() {
            cx.measure_child(*first, Proposal { width: Some(width), height: Some(upper) });
        }
        if let Some(second) = children.get(1).filter(|_| self.both) {
            cx.measure_child(*second, Proposal { width: Some(width), height: Some(lower) });
        }
        Size { width, height }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.total = self.total_of(size);
        if self.side_by_side {
            self.arrange_side_by_side(cx, size);
            return;
        }
        let children = self.shown_children(cx);
        let lower = self.kept_in(size.height);
        let bar = self.bar_at(size.height);
        let upper = if self.both { bar as u32 } else { size.height };
        if let Some(first) = children.first() {
            cx.measure_child(*first, Proposal { width: Some(size.width), height: Some(upper) });
            cx.place_child(*first, Rect::new(0, 0, size.width, upper));
        }
        if let Some(second) = children.get(1) {
            if self.both {
                cx.measure_child(*second, Proposal { width: Some(size.width), height: Some(lower) });
                cx.place_child(*second, Rect::new(0, bar + BAR as i32, size.width, lower));
            } else {
                cx.place_child(*second, Rect::new(0, size.height as i32, 0, 0));
            }
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        if !self.both {
            return;
        }
        let (w, h) = (cx.width(), cx.height());
        let (face, ink) = (cx.theme().face, cx.theme().shadow);
        let rect = if self.side_by_side {
            let x = self.bar_at(w);
            let middle = h as i32 / 2;
            cx.bevel(Rect::new(x, 0, BAR, h), face, false);
            if cx.enabled() {
                cx.fill(Rect::new(x + 2, middle - 8, 1, 16), ink);
                cx.fill(Rect::new(x + 4, middle - 8, 1, 16), ink);
            }
            Rect::new(x, 0, BAR, h)
        } else {
            let y = self.bar_at(h);
            let middle = w as i32 / 2;
            cx.bevel(Rect::new(0, y, w, BAR), face, false);
            if cx.enabled() {
                cx.fill(Rect::new(middle - 8, y + 2, 16, 1), ink);
                cx.fill(Rect::new(middle - 8, y + 4, 16, 1), ink);
            }
            Rect::new(0, y, w, BAR)
        };
        if cx.focused() {
            cx.focus_ring(rect);
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let size = cx.size();
        let total = self.total_of(size);
        let along = |x: i32, y: i32| if self.side_by_side { x } else { y };
        match *event {
            InputEvent::PointerDown { x, y, .. } if self.both => {
                self.drag = Some(along(x, y) - self.bar_at(total));
                cx.capture_pointer();
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } if self.drag.is_some() => {
                let at = along(x, y) - self.drag.unwrap_or(0);
                self.move_bar(cx, total, at);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel if self.drag.is_some() => {
                self.drag = None;
                cx.release_pointer();
                Handled::Yes
            }
            // Only the bar's own keys: others on their way up from the children aren't for it.
            InputEvent::Key { key, mods } if self.both && cx.is_focused() && mods.0 == 0 => {
                let step = KEY_STEP as i32;
                let moved = match (self.side_by_side, key) {
                    (true, Key::Left) | (false, Key::Up) => -step,
                    (true, Key::Right) | (false, Key::Down) => step,
                    _ => return Handled::No,
                };
                self.move_bar(cx, total, self.bar_at(total) + moved);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    /// Only the bar isn't covered by a child.
    fn cursor(&self) -> Cursor {
        match (self.shown, self.side_by_side) {
            (false, _) => Cursor::Arrow,
            (true, false) => Cursor::ResizeVertical,
            (true, true) => Cursor::ResizeHorizontal,
        }
    }
    fn focusable(&self) -> bool {
        self.both
    }
    fn tab_only(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Splitter,
            name: self.name.clone(),
            value: format!("{}", self.position()),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::SetValue(value) = action
            && let Ok(position) = value.parse::<u32>()
        {
            let total = self.total_of(cx.size());
            let before = self.kept_in(total);
            self.set_position(position);
            if self.kept_in(total) != before {
                let id = cx.id();
                cx.emit(Event::Changed(id));
                cx.relayout();
                cx.repaint();
            }
        }
    }
}
impl Container for Split {}
