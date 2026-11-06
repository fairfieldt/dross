//! A machine's color, as a button: a square of it.
use oscar_ui::{Action, Cx, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size, State, Widget};
use alloc::string::String;

const SIZE: u32 = 18;
/// How far in from the edge the color starts.
const EDGE: u32 = 2;

pub(super) struct Swatch {
    label: Msg,
    name: String,
    color: u32,
    chosen: bool,
    pressed: bool,
}

impl Swatch {
    /// `label` says what using it does, or which color it is, as the color alone can't.
    pub(super) fn new(label: Msg, color: u32) -> Self {
        Self { label, name: String::new(), color, chosen: false, pressed: false }
    }
    /// Call through `Ui::update`.
    pub(super) fn set_color(&mut self, color: u32) {
        self.color = color;
    }
    /// Whether this is the color chosen in a set of them. Call through `Ui::update`.
    pub(super) fn set_chosen(&mut self, chosen: bool) {
        self.chosen = chosen;
    }
    pub(super) fn set_label(&mut self, label: Msg) {
        self.label = label;
        self.name.clear();
    }
    fn activate(cx: &mut Cx) {
        let id = cx.id();
        cx.emit(Event::Activated(id));
    }
}

impl Widget for Swatch {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        Size { width: SIZE, height: SIZE }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let face = cx.theme().face;
        cx.bevel(Rect::new(0, 0, SIZE, SIZE), face, self.pressed || self.chosen);
        let inner = SIZE - EDGE * 2;
        cx.fill(Rect::new(EDGE as i32, EDGE as i32, inner, inner), self.color);
        if self.chosen {
            // A mark that shows on any of them: white with a dark core.
            cx.fill(Rect::new(6, 6, 6, 6), 0xffffff);
            cx.fill(Rect::new(7, 7, 4, 4), 0x000000);
        }
        if cx.focused() {
            cx.focus_ring(Rect::new(1, 1, SIZE - 2, SIZE - 2));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let size = cx.size();
        let inside = |x: i32, y: i32| x >= 0 && y >= 0 && (x as u32) < size.width && (y as u32) < size.height;
        match event {
            InputEvent::PointerDown { .. } => {
                self.pressed = true;
                cx.capture_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } => {
                if cx.has_capture() && self.pressed != inside(*x, *y) {
                    self.pressed = inside(*x, *y);
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerUp { x, y } => {
                let was = core::mem::replace(&mut self.pressed, false);
                cx.release_pointer();
                cx.repaint();
                if was && inside(*x, *y) {
                    Self::activate(cx);
                }
                Handled::Yes
            }
            InputEvent::Key { key: Key::Enter, .. } | InputEvent::Text(" ") => {
                Self::activate(cx);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn tooltip(&self) -> Option<&str> {
        (!self.name.is_empty()).then_some(&self.name)
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Button,
            name: self.name.clone(),
            state: State { selected: self.chosen, ..State::default() },
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            Self::activate(cx);
        }
    }
}
