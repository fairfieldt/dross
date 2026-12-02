use crate::{
    Action, Cx, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Scale, Semantics,
    Size, Widget, widget::DefaultRole,
};
use alloc::string::String;
use oscar_text::{TextLayout, Truncate};

const PAD_X: u32 = 10;
const PAD_Y: u32 = 4;
/// Room around a link's text, for its focus ring.
const LINK_PAD: u32 = 2;

pub struct Button {
    message: Option<Msg>,
    text: Option<String>,
    layout: Option<TextLayout>,
    /// What shows, cut to fit, if it's too wide as it is.
    cut: Option<TextLayout>,
    pressed: bool,
    role: DefaultRole,
    link: bool,
}
impl Button {
    pub fn new(message: Msg) -> Self {
        Self {
            message: Some(message),
            text: None,
            layout: None,
            cut: None,
            pressed: false,
            role: DefaultRole::None,
            link: false,
        }
    }
    /// A label that isn't the program's own words, such as an answer an agent offered.
    pub fn plain(label: impl Into<String>) -> Self {
        Self {
            message: None,
            text: Some(String::from(oscar_text::clean::display(&label.into()))),
            layout: None,
            cut: None,
            pressed: false,
            role: DefaultRole::None,
            link: false,
        }
    }
    /// Looks like a link: underlined text in the link color, with no panel. It works as any button does. With too little
    /// room it says as much as fits, and the rest in a tooltip.
    pub fn link(mut self) -> Self {
        self.link = true;
        self
    }
    /// Changes the label. Call through `Ui::update`.
    pub fn set_message(&mut self, message: Msg) {
        self.message = Some(message);
        self.layout = None;
        self.cut = None;
    }
    /// Changes a label that isn't the program's own words. Call through `Ui::update`.
    pub fn set_plain(&mut self, label: impl Into<String>) {
        self.message = None;
        self.text = Some(String::from(oscar_text::clean::display(&label.into())));
        self.layout = None;
        self.cut = None;
    }
    /// Enter activates it when no control takes the key.
    pub fn default(mut self) -> Self {
        self.role = match self.role {
            DefaultRole::Cancel => DefaultRole::Both,
            _ => DefaultRole::Default,
        };
        self
    }
    /// Escape activates it.
    pub fn cancel(mut self) -> Self {
        self.role = match self.role {
            DefaultRole::Default => DefaultRole::Both,
            _ => DefaultRole::Cancel,
        };
        self
    }
    fn ensure_layout(&mut self, cx: &mut Cx) {
        if self.layout.is_none() {
            let text = match &self.message {
                Some(message) => cx.format(message),
                None => self.text.clone().unwrap_or_default(),
            };
            let size = cx.theme().text_size;
            let (system, style) = cx.interface_text(size);
            self.layout = Some(system.layout(&text, &style, None));
            self.text = Some(text);
        }
    }
    fn activate(cx: &mut Cx) {
        let id = cx.id();
        cx.emit(Event::Activated(id));
    }
    fn paint_link(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let scale = cx.scale();
        let color = if cx.enabled() { cx.theme().link } else { cx.theme().disabled_ink };
        if let Some(layout) = self.cut.as_ref().or(self.layout.as_ref()) {
            let (x, y) = (LINK_PAD as i32, LINK_PAD as i32);
            cx.text(layout, x, y, color);
            let under = y + scale.logical_toward_zero(layout.baseline()) + 2;
            cx.fill(Rect::new(x, under, scale.logical(layout.width()), 1), color);
        }
        if cx.focused() {
            cx.focus_ring(Rect::new(0, 0, w, h));
        }
    }
}
impl Widget for Button {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.layout = None;
        self.cut = None;
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.ensure_layout(cx);
        let layout = self.layout.as_ref().unwrap();
        let (pad_x, pad_y) = if self.link { (LINK_PAD, LINK_PAD) } else { (PAD_X, PAD_Y) };
        let width = cx.to_logical(layout.width()) + pad_x * 2;
        Size {
            width: proposal.width.map_or(width, |room| width.min(room)),
            height: cx.to_logical(layout.height()) + pad_y * 2,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let pad_x = if self.link { LINK_PAD } else { PAD_X };
        let room = cx.to_physical(size.width.saturating_sub(pad_x * 2));
        self.cut = None;
        if self.layout.as_ref().is_some_and(|layout| layout.width() > room) {
            let words = self.text.clone().unwrap_or_default();
            let text_size = cx.theme().text_size;
            let (system, style) = cx.interface_text(text_size);
            self.cut = Some(system.layout_truncated(&words, &style, room, Truncate::End).0);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        if self.link {
            self.paint_link(cx);
            return;
        }
        let face = cx.theme().face;
        cx.bevel(Rect::new(0, 0, w, h), face, self.pressed);
        if let Some(layout) = self.cut.as_ref().or(self.layout.as_ref()) {
            let scale = cx.scale();
            let shift = i32::from(self.pressed);
            let ink = cx.ink();
            let x = scale.logical_toward_zero((scale.physical_signed(w as i32) - layout.width() as i32) / 2) + shift;
            let y = scale.logical_toward_zero((scale.physical_signed(h as i32) - layout.height() as i32) / 2) + shift;
            cx.text(layout, x, y, ink);
        }
        if cx.focused() && w >= 6 && h >= 6 {
            cx.focus_ring(Rect::new(3, 3, w - 6, h - 6));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match event {
            InputEvent::PointerDown { .. } => {
                self.pressed = true;
                cx.capture_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } => {
                let size = cx.size();
                let inside =
                    *x >= 0 && *y >= 0 && (*x as u32) < size.width && (*y as u32) < size.height;
                if self.pressed != inside && cx.has_capture() {
                    self.pressed = inside;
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
                let size = cx.size();
                let inside =
                    *x >= 0 && *y >= 0 && (*x as u32) < size.width && (*y as u32) < size.height;
                let was_pressed = core::mem::replace(&mut self.pressed, false);
                cx.release_pointer();
                cx.repaint();
                if was_pressed && inside {
                    Self::activate(cx);
                }
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::Enter, ..
            }
            | InputEvent::Text(" ") => {
                // Held down, it activates once.
                if !cx.key_repeat() {
                    Self::activate(cx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn baseline(&self, scale: Scale) -> Option<i32> {
        let pad = if self.link { LINK_PAD } else { PAD_Y };
        self.layout.as_ref().map(|l| scale.logical_floor(l.baseline()) + pad as i32)
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Button,
            name: self.text.clone().unwrap_or_default(),
            value: String::new(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            Self::activate(cx);
        }
    }
    fn default_role(&self) -> DefaultRole {
        self.role
    }
    fn tooltip(&self) -> Option<&str> {
        self.cut.as_ref().and(self.text.as_deref())
    }
}
