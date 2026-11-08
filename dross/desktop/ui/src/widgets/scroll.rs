use crate::{
    Anchor, Container, Cx, Dir, Event, Handled, InputEvent, Key, Mods, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::string::String;

const MIN_THUMB: u32 = 16;
/// How many lines a notch of the wheel moves.
const WHEEL_LINES: u32 = 3;
const LINE: u32 = 16;

/// A vertically scrolling view of one child. Children outside the view aren't drawn.
pub struct Scroll {
    offset: u32,
    content: u32,
    view: u32,
    follow_end: bool,
    /// While dragging: where in the thumb the pointer took hold.
    drag: Option<i32>,
    bar_width: u32,
    rtl: bool,
    /// The child's width when last placed, and the place to hold when that next happens.
    child_width: u32,
    anchor: Option<Anchor>,
    /// How far below that place the view's top was.
    anchor_into: u32,
    /// Where to go when the child is next placed, whatever else it holds.
    going: Option<u32>,
    /// What shows where a short child leaves room.
    background: Option<u32>,
    /// The most height it takes, if it's only to scroll when its child needs more.
    most: Option<u32>,
    reports: bool,
}
impl Scroll {
    pub fn new() -> Self {
        Self {
            offset: 0,
            content: 0,
            view: 0,
            follow_end: false,
            drag: None,
            bar_width: 18,
            rtl: false,
            child_width: 0,
            anchor: None,
            anchor_into: 0,
            going: None,
            background: None,
            most: None,
            reports: false,
        }
    }
    /// The color behind a child too short to fill the view.
    pub fn background(mut self, color: u32) -> Self {
        self.background = Some(color);
        self
    }
    /// Takes no more height than this, and only as much as its child needs. Its bar shows only when that's more.
    pub fn at_most(mut self, height: u32) -> Self {
        self.most = Some(height);
        self
    }
    /// Stays at the end as content grows, unless the user scrolled away, as a transcript does.
    pub fn follow_end(mut self) -> Self {
        self.follow_end = true;
        self
    }
    /// Keeps what's at the top of the view there when the child next changes size, if the child
    /// can say where things are. Call through `Ui::update`, before changing the child.
    pub fn hold_position(&mut self, cx: &mut Cx) {
        if self.anchor.is_none()
            && self.offset != 0
            && let Some(child) = cx.children().first().copied()
        {
            self.anchor = cx.child_anchor_at(child, self.offset);
            // A place is the top of a line, and the view may be partway down one.
            self.anchor_into = self.anchor.as_ref().and_then(|a| cx.child_anchor_y(child, a)).map_or(0, |y| self.offset.saturating_sub(y));
        }
    }
    /// The same, for a child that knows the place itself, because it's the one changing.
    pub(crate) fn hold_at(&mut self, anchor: Anchor) {
        if self.anchor.is_none() && self.offset != 0 {
            self.anchor = Some(anchor);
            self.anchor_into = 0;
        }
    }
    fn max_offset(&self) -> u32 {
        self.content.saturating_sub(self.view)
    }
    pub fn offset(&self) -> u32 {
        self.offset
    }
    /// How much shows at a time.
    pub fn view(&self) -> u32 {
        self.view
    }
    /// Raises `Event::Scrolled` when the view moves by the user's hand or the program's, not as content grows.
    pub fn report_scrolling(mut self) -> Self {
        self.reports = true;
        self
    }
    /// Whether the end of the content is in view.
    pub fn at_end(&self) -> bool {
        self.offset >= self.max_offset()
    }
    /// Scrolls by whole pages. Call through `Ui::update`.
    pub fn page(&mut self, cx: &mut Cx, pages: i32) {
        let step = self.view.saturating_sub(LINE).max(LINE) as i64;
        self.scroll_to(cx, (self.offset as i64 + step * pages as i64).max(0) as u32);
    }
    /// Moves the view. Call through `Ui::update`, or from an event.
    pub fn scroll_to(&mut self, cx: &mut Cx, offset: u32) {
        let offset = offset.min(self.max_offset());
        if offset != self.offset {
            self.offset = offset;
            cx.relayout();
            cx.repaint();
            if self.reports {
                let id = cx.id();
                cx.emit(Event::Scrolled(id));
            }
        }
    }
    /// Moves the view once the child, which has just changed, has its new height. Call through `Ui::update`.
    pub fn scroll_to_when_placed(&mut self, cx: &mut Cx, offset: u32) {
        self.going = Some(offset);
        cx.relayout();
        cx.repaint();
    }

    /// Moves the view to show this much of the child, `y` being from the top of the view, and says how far that moved it
    /// down the view. What's taller than the view is left as it is, as it knows what of itself matters.
    pub(crate) fn reveal(&mut self, cx: &mut Cx, y: i32, height: u32) -> i32 {
        if height >= self.view {
            return 0;
        }
        let was = self.offset;
        if y < 0 {
            self.scroll_to(cx, was.saturating_sub(y.unsigned_abs()));
        } else if y as u32 + height > self.view {
            self.scroll_to(cx, was + (y as u32 + height - self.view));
        }
        was as i32 - self.offset as i32
    }
    fn thumb(&self) -> (i32, u32) {
        if self.content <= self.view || self.view == 0 {
            return (0, self.view);
        }
        let height = ((self.view as u64 * self.view as u64 / self.content as u64) as u32)
            .max(MIN_THUMB)
            .min(self.view);
        let travel = self.view - height;
        let y = (self.offset as u64 * travel as u64 / self.max_offset().max(1) as u64) as i32;
        (y, height)
    }
    fn bar_x(&self, width: u32) -> i32 {
        if self.rtl {
            0
        } else {
            width.saturating_sub(self.bar_width) as i32
        }
    }
    fn on_bar(&self, cx: &Cx, x: i32) -> bool {
        let start = self.bar_x(cx.size().width);
        x >= start && x < start + self.bar_width as i32
    }
}
fn proposal_of(width: Option<u32>) -> Proposal {
    Proposal { width, height: None }
}
impl Default for Scroll {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for Scroll {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.bar_width = cx.theme().scrollbar;
        self.rtl = cx.direction() == Dir::Rtl;
        let Some(child) = cx.children().first().copied() else {
            return Size {
                width: self.bar_width,
                height: 0,
            };
        };
        if let Some(most) = self.most {
            let whole = cx.measure_child(child, proposal_of(proposal.width));
            if whole.height <= most {
                self.bar_width = 0;
                return Size {
                    width: whole.width,
                    height: proposal.height.map_or(whole.height, |h| whole.height.min(h)),
                };
            }
        }
        let width = proposal.width.map(|w| w.saturating_sub(self.bar_width));
        // Rewrapping moves everything, so this must be noted before the child rewraps.
        if width.is_some_and(|w| w != self.child_width) && self.child_width != 0 {
            self.hold_position(cx);
        }
        let size = cx.measure_child(child, proposal_of(width));
        let tall = self.most.map_or(size.height, |most| size.height.min(most));
        Size {
            width: size.width + self.bar_width,
            height: proposal.height.map_or(tall, |h| tall.min(h)),
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let Some(child) = cx.children().first().copied() else {
            return;
        };
        let width = size.width.saturating_sub(self.bar_width);
        // A cached measure means nothing has noted the new width yet.
        if width != self.child_width && self.child_width != 0 {
            self.hold_position(cx);
        }
        let content = cx.measure_child(
            child,
            Proposal {
                width: Some(width),
                height: None,
            },
        );
        let at_end = self.offset >= self.max_offset();
        self.content = content.height;
        self.view = size.height;
        self.child_width = width;
        if self.follow_end && at_end {
            self.offset = self.max_offset();
        }
        if let Some(offset) = self.going.take() {
            self.offset = offset;
            self.anchor = None;
        }
        self.offset = self.offset.min(self.max_offset());
        let x = if self.rtl { self.bar_width as i32 } else { 0 };
        let place = |offset: u32| Rect::new(x, -(offset as i32), width, content.height);
        cx.place_child(child, place(self.offset));
        // Only placing a child is sure to have rewrapped it, so its places are known only now.
        let anchor = self.anchor.take().filter(|_| !(self.follow_end && at_end));
        if let Some(y) = anchor.and_then(|a| cx.child_anchor_y(child, &a)) {
            let held = (y + self.anchor_into).min(self.max_offset());
            if held != self.offset {
                self.offset = held;
                cx.place_child(child, place(held));
            }
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let x = self.bar_x(w);
        if let Some(color) = self.background {
            cx.fill(Rect::new(0, 0, w, h), color);
        }
        if self.bar_width == 0 {
            return;
        }
        let (face, shadow) = (cx.theme().face, cx.theme().shadow);
        cx.bevel(Rect::new(x, 0, self.bar_width, h), shadow, true);
        let (y, height) = self.thumb();
        cx.bevel(
            Rect::new(x + 2, y, self.bar_width.saturating_sub(4), height),
            face,
            false,
        );
        if cx.focused() {
            cx.focus_ring(Rect::new(x, 0, self.bar_width, h));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match event {
            InputEvent::PointerDown { x, y, .. } if self.on_bar(cx, *x) => {
                let (thumb, height) = self.thumb();
                if *y >= thumb && *y < thumb + height as i32 {
                    self.drag = Some(*y - thumb);
                    cx.capture_pointer();
                } else {
                    self.page(cx, if *y < thumb { -1 } else { 1 });
                }
                Handled::Yes
            }
            InputEvent::PointerMove { y, .. } if self.drag.is_some() => {
                let (_, height) = self.thumb();
                let travel = self.view.saturating_sub(height).max(1) as i64;
                let top = (*y - self.drag.unwrap_or(0)).max(0) as i64;
                self.scroll_to(cx, (top * self.max_offset() as i64 / travel) as u32);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel if self.drag.is_some() => {
                self.drag = None;
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::Key { key, mods } => {
                match key {
                    Key::Up => self.scroll_to(cx, self.offset.saturating_sub(LINE)),
                    Key::Down => self.scroll_to(cx, self.offset.saturating_add(LINE)),
                    // With Ctrl it's the program's, as going between tabs is.
                    Key::PageUp if !mods.has(Mods::CTRL) => self.page(cx, -1),
                    Key::PageDown if !mods.has(Mods::CTRL) => self.page(cx, 1),
                    Key::Home => self.scroll_to(cx, 0),
                    Key::End => self.scroll_to(cx, self.max_offset()),
                    _ => return Handled::No,
                }
                Handled::Yes
            }
            // Nothing to scroll, it's for what's around this.
            InputEvent::Wheel { delta } if self.content > self.view => {
                let offset = self.offset as i64 - *delta as i64 * (LINE * WHEEL_LINES) as i64;
                self.scroll_to(cx, offset.clamp(0, u32::MAX as i64) as u32);
                Handled::Yes
            }
            InputEvent::FocusIn | InputEvent::FocusOut => {
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        // Only worth a stop in tab order when there's somewhere to go.
        self.content > self.view
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::ScrollArea,
            name: String::new(),
            value: alloc::format!("{}/{}", self.offset, self.max_offset()),
            ..Semantics::default()
        }
    }
}
impl Container for Scroll {}
