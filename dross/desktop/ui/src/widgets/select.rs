//! A closed list: shows one choice, and a popup offers the rest.
use super::menu::MenuPopup;
use super::type_ahead::TypeAhead;
use crate::{
    Action, Cx, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::TextLayout;

const PAD_X: u32 = 5;
const PAD_Y: u32 = 2;
const ARROW: u32 = 16;

/// Choosing a row emits `Event::RowChosen`, and so does typing the start of one. With nothing chosen
/// it shows blank, as when a selection has several fonts in it.
pub struct Select {
    label: Msg,
    name: String,
    options: Vec<String>,
    chosen: Option<usize>,
    layouts: Vec<TextLayout>,
    /// Whether it stays out of tab order and leaves the keyboard where it was, as a toolbar's does.
    in_toolbar: bool,
    laid_out: bool,
    wide: u32,
    tall: u32,
    rtl: bool,
    type_ahead: TypeAhead,
}
impl Select {
    /// `label` names it for tests and assistive technology.
    pub fn new(label: Msg, options: Vec<String>) -> Self {
        Self {
            label,
            name: String::new(),
            options,
            chosen: None,
            layouts: Vec::new(),
            in_toolbar: false,
            laid_out: false,
            wide: 0,
            tall: 0,
            rtl: false,
            type_ahead: TypeAhead::default(),
        }
    }
    /// For a toolbar: using it leaves the keyboard where it was.
    pub fn in_toolbar(mut self) -> Self {
        self.in_toolbar = true;
        self
    }
    /// Call through `Ui::update`.
    pub fn set_chosen(&mut self, chosen: Option<usize>) {
        self.chosen = chosen.filter(|c| *c < self.options.len());
    }
    pub fn chosen(&self) -> Option<usize> {
        self.chosen
    }
    /// The option's text.
    pub fn option(&self, index: usize) -> Option<&str> {
        self.options.get(index).map(String::as_str)
    }
    pub fn options(&self) -> &[String] {
        &self.options
    }
    fn open(&self, cx: &mut Cx) {
        if self.options.is_empty() {
            return;
        }
        let id = cx.id();
        let size = cx.size();
        let chosen = self.chosen.unwrap_or(usize::MAX);
        let popup = MenuPopup::choices(&self.options, chosen, id, size.width);
        cx.open_popup(popup, Rect::new(0, 0, size.width, size.height));
    }
}
impl Widget for Select {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        if !self.laid_out {
            self.laid_out = true;
            self.rtl = cx.direction() == crate::Dir::Rtl;
            self.name = cx.format(&self.label);
            let size = cx.theme().text_size;
            let (text, style) = cx.interface_text(size);
            let strut = text.layout("Mg", &style, None);
            let (mut wide, mut tall) = (0, strut.height());
            self.layouts = self
                .options
                .iter()
                .map(|option| {
                    let layout = text.layout(option, &style, None);
                    wide = wide.max(layout.width());
                    tall = tall.max(layout.height());
                    layout
                })
                .collect();
            self.wide = cx.to_logical(wide);
            self.tall = cx.to_logical(tall);
        }
        Size {
            width: self.wide + PAD_X * 2 + ARROW,
            height: self.tall + PAD_Y * 2,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (paper, face) = (cx.theme().paper, cx.theme().face);
        cx.bevel(Rect::new(0, 0, w, h), paper, true);
        let ink = cx.ink();
        if let Some(layout) = self.chosen.and_then(|c| self.layouts.get(c)) {
            let x = if self.rtl {
                w as i32 - PAD_X as i32 - layout.width().div_ceil(cx.scale()) as i32
            } else {
                PAD_X as i32
            };
            cx.text(layout, x, PAD_Y as i32, ink);
        }
        let x = if self.rtl { 1 } else { w as i32 - ARROW as i32 };
        cx.bevel(Rect::new(x, 1, ARROW - 1, h.saturating_sub(2)), face, false);
        let middle = x + ARROW as i32 / 2 - 1;
        let top = h as i32 / 2 - 2;
        for row in 0..4 {
            cx.fill(
                Rect::new(middle - 3 + row, top + row, (7 - row * 2) as u32, 1),
                ink,
            );
        }
        if cx.focused() && w >= 6 && h >= 6 {
            let x = if self.rtl { ARROW as i32 + 2 } else { 2 };
            cx.focus_ring(Rect::new(x, 2, w - ARROW - 4, h - 4));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { .. } => {
                self.open(cx);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => Handled::Yes,
            InputEvent::Key {
                key: Key::Enter | Key::Down,
                ..
            } => {
                self.open(cx);
                Handled::Yes
            }
            // Typing goes to what starts that way. A space belongs to a search already going.
            InputEvent::Text(text) if text != " " || self.type_ahead.searching(cx.shared.now) => {
                let options = &self.options;
                let found = self.type_ahead.find(cx.shared.now, text, self.chosen, options.len(), |row| {
                    options.get(row).map(String::as_str)
                });
                if let Some(row) = found {
                    let id = cx.id();
                    cx.emit(Event::RowChosen(id, row));
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        !self.in_toolbar
    }
    fn baseline(&self) -> Option<i32> {
        self.layouts.first().map(|l| l.baseline() + PAD_Y as i32)
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Select,
            name: self.name.clone(),
            value: self
                .chosen
                .and_then(|c| self.options.get(c))
                .cloned()
                .unwrap_or_default(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(index) = *action
            && index < self.options.len()
        {
            let id = cx.id();
            cx.emit(Event::RowChosen(id, index));
        }
    }
}
