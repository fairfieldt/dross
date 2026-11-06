//! An inch ruler over a page, with margin markers to drag.
use crate::{Cursor, Cx, Event, Handled, InputEvent, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget};
use alloc::{string::String, vec::Vec};
use oscar_text::TextLayout;

const HEIGHT: u32 = 20;
const NUMBER_SIZE: u32 = 10;
/// Ticks to an inch, and how near a marker must be to be taken.
const TICKS: u32 = 8;
const GRAB: i32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Left,
    Right,
}

/// Drawn from `origin`, the page's left edge. Dragging a marker emits `Event::Changed`.
pub struct Ruler {
    label: Msg,
    name: String,
    per_inch: u32,
    origin: i32,
    page: u32,
    left: u32,
    right: u32,
    numbers: Vec<TextLayout>,
    drag: Option<Marker>,
    /// The pointer is near enough a marker to take it.
    near: bool,
}
impl Ruler {
    /// `per_inch` is how many logical pixels make an inch. `label` names it for tests.
    pub fn new(label: Msg, per_inch: u32) -> Self {
        Self {
            label,
            name: String::new(),
            per_inch: per_inch.max(1),
            origin: 0,
            page: 0,
            left: 0,
            right: 0,
            numbers: Vec::new(),
            drag: None,
            near: false,
        }
    }
    /// Says where the page is and what its margins are, in logical pixels. Call through `Ui::update`.
    pub fn set_page(&mut self, origin: i32, page: u32, left: u32, right: u32) {
        (self.origin, self.page, self.left, self.right) = (origin, page, left, right);
    }
    /// The left and right margins, in logical pixels.
    pub fn margins(&self) -> (u32, u32) {
        (self.left, self.right)
    }
    fn marker_at(&self, x: i32) -> Option<Marker> {
        let left = self.origin + self.left as i32;
        let right = self.origin + self.page as i32 - self.right as i32;
        if (x - left).abs() <= GRAB {
            Some(Marker::Left)
        } else if (x - right).abs() <= GRAB {
            Some(Marker::Right)
        } else {
            None
        }
    }
    /// The margin a dragged marker makes, to the nearest tick and leaving at least an inch of text.
    fn dragged(&self, x: i32, marker: Marker) -> u32 {
        let at = (x - self.origin).clamp(0, self.page as i32) as u32;
        let wanted = match marker {
            Marker::Left => at,
            Marker::Right => self.page - at,
        };
        let ticks = (wanted * TICKS + self.per_inch / 2) / self.per_inch;
        let snapped = ticks * self.per_inch / TICKS;
        let other = if marker == Marker::Left { self.right } else { self.left };
        snapped.min(self.page.saturating_sub(other + self.per_inch))
    }
}
impl Widget for Ruler {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        let inches = self.page / self.per_inch + 1;
        if self.numbers.len() < inches as usize {
            let (text, style) = cx.interface_text(NUMBER_SIZE);
            self.numbers = (0..inches)
                .map(|inch| {
                    let label = alloc::format!("{inch}");
                    text.layout(&label, &style, None)
                })
                .collect();
        }
        Size {
            width: proposal.width.unwrap_or(self.page),
            height: HEIGHT,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let theme = *cx.theme();
        cx.fill(Rect::new(0, 0, w, h), theme.face);
        let (left, right) = (
            self.origin + self.left as i32,
            self.origin + self.page as i32 - self.right as i32,
        );
        cx.fill(
            Rect::new(self.origin, 2, self.page, h.saturating_sub(5)),
            theme.shadow,
        );
        cx.fill(
            Rect::new(left, 2, (right - left).max(0) as u32, h.saturating_sub(5)),
            theme.paper,
        );
        cx.fill(Rect::new(0, h as i32 - 1, w, 1), theme.shadow);
        for tick in 0..=self.page * TICKS / self.per_inch {
            let x = self.origin + (tick * self.per_inch / TICKS) as i32;
            let inside = x >= left && x < right;
            let color = if inside { theme.ink } else { theme.light };
            match tick % TICKS {
                0 => {
                    if let Some(number) = self.numbers.get((tick / TICKS) as usize)
                        && tick != 0
                    {
                        // Beside its mark, so that a margin on the same inch can't split it.
                        let text = x + 2;
                        let ink = if x + 2 >= left && x + 2 < right { theme.ink } else { theme.light };
                        cx.text(number, text, 2, ink);
                    }
                    cx.fill(Rect::new(x, h as i32 - 9, 1, 5), color);
                }
                4 => cx.fill(Rect::new(x, h as i32 - 9, 1, 5), color),
                _ => cx.fill(Rect::new(x, h as i32 - 7, 1, 3), color),
            }
        }
        for x in [left, right] {
            for row in 0..4 {
                cx.fill(
                    Rect::new(x - row, h as i32 - 5 + row, row as u32 * 2 + 1, 1),
                    theme.ink,
                );
            }
        }
    }
    fn cursor(&self) -> Cursor {
        if self.near || self.drag.is_some() {
            Cursor::ResizeHorizontal
        } else {
            Cursor::Arrow
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        if let InputEvent::PointerMove { x, .. } = *event {
            self.near = self.marker_at(x).is_some();
        }
        match *event {
            InputEvent::PointerDown { x, .. } => {
                self.drag = self.marker_at(x);
                if self.drag.is_some() {
                    cx.capture_pointer();
                }
                Handled::Yes
            }
            InputEvent::PointerMove { x, .. } if self.drag.is_some() => {
                let Some(marker) = self.drag else {
                    return Handled::No;
                };
                let margin = self.dragged(x, marker);
                let now = match marker {
                    Marker::Left => &mut self.left,
                    Marker::Right => &mut self.right,
                };
                if *now != margin {
                    *now = margin;
                    let id = cx.id();
                    cx.emit(Event::Changed(id));
                    cx.repaint();
                }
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
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Group,
            name: self.name.clone(),
            value: alloc::format!("{} {}", self.left, self.right),
        }
    }
}
