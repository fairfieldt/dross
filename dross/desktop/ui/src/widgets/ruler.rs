//! An inch ruler over a page, with margin markers to drag.
use crate::{Cursor, Cx, Event, Handled, InputEvent, Item, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size, State, Widget, m};
use alloc::{string::String, vec, vec::Vec};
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

/// Drawn from `origin`, the page's left edge. Dragging a marker emits `Event::Changed`, and so does
/// moving one from the keyboard once Tab has reached it: Up and Down say which, and Left and Right
/// move it a tick. A page has a left and a right whatever the language, so this doesn't mirror.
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
    /// The marker the keyboard moves, and what the markers are called.
    active: Marker,
    names: [String; 2],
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
            active: Marker::Left,
            names: [String::new(), String::new()],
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
        self.at_tick(marker, self.tick_of(wanted))
    }
    fn tick_of(&self, margin: u32) -> u32 {
        (margin * TICKS + self.per_inch / 2) / self.per_inch
    }
    fn at_tick(&self, marker: Marker, ticks: u32) -> u32 {
        let snapped = ticks * self.per_inch / TICKS;
        let other = if marker == Marker::Left { self.right } else { self.left };
        snapped.min(self.page.saturating_sub(other + self.per_inch))
    }
    fn set_margin(&mut self, cx: &mut Cx, marker: Marker, margin: u32) {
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
    }
    /// Moves the keyboard's marker a tick to the left or the right, by changing its margin.
    fn nudge(&mut self, cx: &mut Cx, rightward: bool) {
        let marker = self.active;
        let margin = if marker == Marker::Left { self.left } else { self.right };
        let tick = self.tick_of(margin);
        let grows = rightward == (marker == Marker::Left);
        let tick = if grows { tick + 1 } else { tick.saturating_sub(1) };
        self.set_margin(cx, marker, self.at_tick(marker, tick));
    }
    fn marker_x(&self, marker: Marker) -> i32 {
        match marker {
            Marker::Left => self.origin + self.left as i32,
            Marker::Right => self.origin + self.page as i32 - self.right as i32,
        }
    }
}
impl Widget for Ruler {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.numbers.clear();
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
            self.names = [cx.format(&m::left_margin()), cx.format(&m::right_margin())];
        }
        let inches = self.page / self.per_inch + 1;
        if self.numbers.len() < inches as usize {
            let labels: Vec<String> = (0..inches).map(|inch| cx.intl().number(inch as i64)).collect();
            let (text, style) = cx.interface_text(NUMBER_SIZE);
            self.numbers = labels.iter().map(|label| text.layout(label, &style, None)).collect();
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
        if cx.focused() {
            let x = self.marker_x(self.active);
            cx.focus_ring(Rect::new(x - 6, h as i32 - 7, 13, 7));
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
                self.set_margin(cx, marker, margin);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel if self.drag.is_some() => {
                self.drag = None;
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::Key { key: Key::Left, .. } => {
                self.nudge(cx, false);
                Handled::Yes
            }
            InputEvent::Key { key: Key::Right, .. } => {
                self.nudge(cx, true);
                Handled::Yes
            }
            InputEvent::Key { key: Key::Up | Key::Down, .. } => {
                self.active = if self.active == Marker::Left { Marker::Right } else { Marker::Left };
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        self.page != 0
    }
    fn tab_only(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        let item = |marker: Marker, name: &String, margin: u32| Item {
            role: Role::Slider,
            name: name.clone(),
            value: alloc::format!("{margin}"),
            state: State { selected: self.active == marker, ..State::default() },
            enabled: true,
            rect: Rect::new(self.marker_x(marker) - GRAB, 0, GRAB as u32 * 2 + 1, HEIGHT),
        };
        Semantics {
            role: Role::Group,
            name: self.name.clone(),
            value: alloc::format!("{} {}", self.left, self.right),
            items: vec![
                item(Marker::Left, &self.names[0], self.left),
                item(Marker::Right, &self.names[1], self.right),
            ],
            ..Semantics::default()
        }
    }
}
