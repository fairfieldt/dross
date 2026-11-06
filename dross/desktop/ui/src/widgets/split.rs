//! Two controls one above the other, with a bar between them to drag.
use crate::{Container, Cursor, Cx, Handled, InputEvent, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget};
use alloc::string::String;

const BAR: u32 = 6;
const LEAST: u32 = 48;

/// Two children stacked. The lower can be hidden, and then the upper has all the room.
pub struct Split {
    lower: u32,
    shown: bool,
    /// While dragging: how far above the bar's top the pointer took hold.
    drag: Option<i32>,
}
impl Split {
    /// `lower` is the lower child's height until the user drags the bar.
    pub fn new(lower: u32) -> Self {
        Self {
            lower,
            shown: true,
            drag: None,
        }
    }
    /// Shows or hides the lower child. Call through `Ui::update`.
    pub fn show_lower(&mut self, shown: bool) {
        self.shown = shown;
    }
    pub fn lower_shown(&self) -> bool {
        self.shown
    }
    fn lower_height(&self, height: u32) -> u32 {
        let most = height.saturating_sub(BAR + LEAST).max(LEAST);
        self.lower.clamp(LEAST.min(most), most)
    }
    fn bar_y(&self, height: u32) -> i32 {
        height.saturating_sub(self.lower_height(height) + BAR) as i32
    }
}
impl Widget for Split {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let width = proposal.width.unwrap_or(0);
        let height = proposal.height.unwrap_or(LEAST * 2 + BAR);
        let children = cx.children().to_vec();
        let lower = self.lower_height(height);
        let upper = if self.shown { self.bar_y(height) as u32 } else { height };
        if let Some(first) = children.first() {
            cx.measure_child(*first, Proposal { width: Some(width), height: Some(upper) });
        }
        if let Some(second) = children.get(1).filter(|_| self.shown) {
            cx.measure_child(*second, Proposal { width: Some(width), height: Some(lower) });
        }
        Size { width, height }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let children = cx.children().to_vec();
        let lower = self.lower_height(size.height);
        let bar = self.bar_y(size.height);
        let upper = if self.shown { bar as u32 } else { size.height };
        if let Some(first) = children.first() {
            cx.measure_child(*first, Proposal { width: Some(size.width), height: Some(upper) });
            cx.place_child(*first, Rect::new(0, 0, size.width, upper));
        }
        if let Some(second) = children.get(1) {
            if self.shown {
                cx.measure_child(*second, Proposal { width: Some(size.width), height: Some(lower) });
                cx.place_child(*second, Rect::new(0, bar + BAR as i32, size.width, lower));
            } else {
                cx.place_child(*second, Rect::new(0, size.height as i32, 0, 0));
            }
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        if !self.shown {
            return;
        }
        let (w, h) = (cx.width(), cx.height());
        let y = self.bar_y(h);
        let (face, ink) = (cx.theme().face, cx.theme().shadow);
        cx.bevel(Rect::new(0, y, w, BAR), face, false);
        let middle = w as i32 / 2;
        cx.fill(Rect::new(middle - 8, y + 2, 16, 1), ink);
        cx.fill(Rect::new(middle - 8, y + 4, 16, 1), ink);
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { y, .. } if self.shown => {
                self.drag = Some(y - self.bar_y(cx.size().height));
                cx.capture_pointer();
                Handled::Yes
            }
            InputEvent::PointerMove { y, .. } if self.drag.is_some() => {
                let height = cx.size().height as i32;
                let top = y - self.drag.unwrap_or(0);
                self.lower = (height - top - BAR as i32).max(0) as u32;
                cx.relayout();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerUp { .. } if self.drag.is_some() => {
                self.drag = None;
                cx.release_pointer();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    /// Only the bar isn't covered by a child.
    fn cursor(&self) -> Cursor {
        if self.shown {
            Cursor::ResizeVertical
        } else {
            Cursor::Arrow
        }
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Group,
            name: String::new(),
            value: String::from(if self.shown { "both" } else { "upper" }),
        }
    }
}
impl Container for Split {}
