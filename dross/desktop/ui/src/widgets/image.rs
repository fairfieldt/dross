//! Pictures as controls: a `Picture` in full color, and an icon in one.
use super::picture::scale_into;
use super::tool::draw_icon;
use super::{Icon, Picture, Text};
use crate::{
    Action, Cx, Dir, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::{string::String, sync::Arc};
use oscar_desktop::canvas::Canvas;
use oscar_text::{TextLayout, clean};

/// A picture, scaled down to fit with its shape kept and never enlarged, in the middle of the room it
/// has. Its text names it for tests and assistive technology, and shows instead while there's no
/// picture. `clickable` makes it a control that emits `Event::Activated`.
pub struct Image {
    alt: Text,
    name: String,
    layout: Option<TextLayout>,
    picture: Option<Arc<Picture>>,
    /// The picture at the size it shows.
    scaled: Option<Canvas>,
    /// The most room it takes, in logical pixels, and whether it takes all of that regardless.
    limit: (u32, u32),
    fixed: bool,
    clickable: bool,
    pressed: bool,
}
impl Image {
    pub fn new(alt: impl Into<Text>) -> Self {
        Self {
            alt: alt.into(),
            name: String::new(),
            layout: None,
            picture: None,
            scaled: None,
            limit: (u32::MAX, u32::MAX),
            fixed: false,
            clickable: false,
            pressed: false,
        }
    }
    pub fn picture(mut self, picture: Arc<Picture>) -> Self {
        self.picture = Some(picture);
        self
    }
    /// It takes no more than this, and only as much as its picture needs.
    pub fn max_size(mut self, width: u32, height: u32) -> Self {
        self.limit = (width, height);
        self
    }
    /// It takes this much room, whatever its picture.
    pub fn fixed_size(mut self, width: u32, height: u32) -> Self {
        self.limit = (width, height);
        self.fixed = true;
        self
    }
    /// A click, Enter or Space on it emits `Event::Activated`, and it can take focus.
    pub fn clickable(mut self) -> Self {
        self.clickable = true;
        self
    }
    /// Changes the picture, or takes it away so that the text shows. Call through `Ui::update`.
    pub fn set_picture(&mut self, picture: Option<Arc<Picture>>) {
        self.picture = picture;
        self.scaled = None;
    }
    fn activate(&self, cx: &mut Cx) {
        if self.clickable {
            let id = cx.id();
            cx.emit(Event::Activated(id));
        }
    }
    /// The size it shows at inside this room, in logical pixels.
    fn fitted(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        let picture = self.picture.as_ref()?;
        Some(picture.fit(width.min(self.limit.0), height.min(self.limit.1)))
    }
    /// The picture at the size it shows, unless that's beyond what a surface can be. Then the text shows.
    fn scale(&mut self, cx: &Cx, width: u32, height: u32) {
        let Some((w, h)) = self.fitted(width, height) else {
            self.scaled = None;
            return;
        };
        let (pw, ph) = (cx.to_physical(w), cx.to_physical(h));
        if self.scaled.as_ref().is_some_and(|c| (c.width(), c.height()) == (pw, ph)) {
            return;
        }
        self.scaled = self.picture.as_ref().and_then(|picture| {
            let mut canvas = Canvas::new(pw, ph).ok()?;
            scale_into(picture, pw, ph, canvas.pixels_mut());
            Some(canvas)
        });
    }
    fn lay_out(&mut self, cx: &mut Cx, width: Option<u32>) {
        let width = width.map(|w| cx.to_physical(w));
        if let Some(layout) = &mut self.layout {
            // With a picture, the words aren't showing.
            if self.picture.is_none() {
                layout.rewrap(width);
            }
            return;
        }
        let size = cx.theme().text_size;
        let (text, style) = match &self.alt {
            Text::Message(message) => {
                self.name = cx.format(message);
                cx.interface_text(size)
            }
            Text::Plain(plain) => {
                self.name = String::from(clean::display(plain));
                cx.content_text(size)
            }
        };
        self.layout = Some(text.layout(&self.name, &style, width));
    }
}
impl Widget for Image {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.layout = None;
        self.scaled = None;
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let room = (
            proposal.width.unwrap_or(u32::MAX).min(self.limit.0),
            proposal.height.unwrap_or(u32::MAX).min(self.limit.1),
        );
        self.lay_out(cx, (room.0 != u32::MAX).then_some(room.0));
        if self.fixed {
            return Size { width: self.limit.0, height: self.limit.1 };
        }
        match self.fitted(room.0, room.1) {
            Some((width, height)) => Size { width, height },
            None => {
                let layout = self.layout.as_ref();
                Size {
                    width: cx.to_logical(layout.map_or(0, |l| l.width())),
                    height: cx.to_logical(layout.map_or(0, |l| l.height())).min(room.1),
                }
            }
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.scale(cx, size.width, size.height);
        self.lay_out(cx, Some(size.width));
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let scale = cx.scale();
        let shift = i32::from(self.pressed);
        match (&self.scaled, &self.layout) {
            (Some(canvas), _) => {
                let (sw, sh) = (scale.logical(canvas.width()), scale.logical(canvas.height()));
                let x = (w as i32 - sw as i32) / 2 + shift;
                let y = (h as i32 - sh as i32) / 2 + shift;
                cx.image(canvas, x, y);
                if !cx.enabled() {
                    let face = cx.theme().face;
                    for row in (0..h as i32).step_by(2) {
                        cx.fill(Rect::new(0, row, w, 1), face);
                    }
                }
            }
            (None, Some(layout)) => {
                let quiet = cx.theme().disabled_ink;
                let y = (h as i32 - scale.logical(layout.height()) as i32) / 2;
                cx.text(layout, shift, y.max(0) + shift, quiet);
            }
            (None, None) => {}
        }
        if cx.focused() {
            cx.focus_ring(Rect::new(0, 0, w, h));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        if !self.clickable {
            return Handled::No;
        }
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
                    self.activate(cx);
                }
                Handled::Yes
            }
            InputEvent::Key { key: Key::Enter, .. } | InputEvent::Text(" ") => {
                // Held down, it activates once.
                if !cx.key_repeat() {
                    self.activate(cx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        self.clickable
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Image,
            name: self.name.clone(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            self.activate(cx);
        }
    }
}

/// An [`Icon`] in one of the theme's colors, the window's ink unless it's given one. When disabled, it
/// draws in the disabled color.
pub struct IconView {
    icon: Icon,
    label: Option<Msg>,
    name: String,
    color: Option<u32>,
    mirrors: bool,
    rtl: bool,
}
impl IconView {
    pub fn new(icon: Icon) -> Self {
        Self {
            icon,
            label: None,
            name: String::new(),
            color: None,
            mirrors: false,
            rtl: false,
        }
    }
    /// What it means, if it means anything, for tests and assistive technology.
    pub fn label(mut self, label: Msg) -> Self {
        self.label = Some(label);
        self
    }
    pub fn color(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }
    /// It points one way, so it turns around when the window reads from the right, as an arrow does.
    /// A check mark or a clock doesn't.
    pub fn mirrors(mut self) -> Self {
        self.mirrors = true;
        self
    }
}
impl Widget for IconView {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        if let Some(label) = &self.label {
            self.name = cx.format(label);
        }
        Size { width: 16, height: 16 }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let color = match self.color.filter(|_| cx.enabled()) {
            Some(color) => color,
            None => cx.ink(),
        };
        let x = (cx.width() as i32 - 16) / 2;
        let y = (cx.height() as i32 - 16) / 2;
        let room = Rect::new(0, 0, cx.width(), cx.height());
        draw_icon(cx, &self.icon, x, y, room, color, self.mirrors && self.rtl);
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Image,
            name: self.name.clone(),
            ..Semantics::default()
        }
    }
}
