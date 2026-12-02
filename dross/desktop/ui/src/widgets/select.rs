//! A closed list: shows one choice, and a popup offers the rest.
use super::label::Text;
use super::menu::MenuPopup;
use super::type_ahead::TypeAhead;
use crate::{
    Action, AnyId, Cx, Event, Handled, InputEvent, Item, Key, Msg, PaintCx, Proposal, Rect, Role, Scale, Semantics, Size,
    State, Widget,
};
use alloc::{string::String, vec::Vec};
use core::any::Any;
use oscar_text::{TextLayout, Truncate, clean};

const PAD_X: u32 = 5;
const PAD_Y: u32 = 2;
const ARROW: u32 = 16;

/// Choosing a row emits `Event::RowChosen`, and so does typing the start of one. With nothing chosen
/// it shows its placeholder or blank, as when a selection has several fonts in it.
pub struct Select {
    label: Msg,
    name: String,
    options: Vec<String>,
    /// The options that can't be chosen, by position. They show in the popup, and one can be the choice.
    disabled: Vec<usize>,
    chosen: Option<usize>,
    placeholder: Option<Msg>,
    placeholder_layout: Option<TextLayout>,
    /// The least and most width, if they're not to follow the widest option.
    widths: Option<(u32, u32)>,
    /// What shows, cut to fit, if it's too wide as it is.
    cut: Option<TextLayout>,
    tip: Option<Text>,
    tip_words: String,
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
            disabled: Vec::new(),
            chosen: None,
            placeholder: None,
            placeholder_layout: None,
            widths: None,
            cut: None,
            tip: None,
            tip_words: String::new(),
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
    /// Shows this when nothing's chosen.
    pub fn placeholder(mut self, placeholder: Msg) -> Self {
        self.placeholder = Some(placeholder);
        self
    }
    /// Keeps its width between these, however wide its options, so that changing them doesn't move
    /// what's beside it. What doesn't fit is cut short.
    pub fn width_between(mut self, least: u32, most: u32) -> Self {
        self.widths = Some((least, most.max(least)));
        self
    }
    /// Says more when the pointer rests on it, as a harness's full name does.
    pub fn tooltip(mut self, tip: impl Into<Text>) -> Self {
        self.tip = Some(tip.into());
        self
    }
    /// Changes what it says then. Call through `Ui::update`.
    pub fn set_tooltip(&mut self, tip: impl Into<Text>) {
        self.tip = Some(tip.into());
        self.tip_words.clear();
    }
    /// Call through `Ui::update`.
    pub fn set_chosen(&mut self, chosen: Option<usize>) {
        self.chosen = chosen.filter(|c| *c < self.options.len());
    }
    pub fn chosen(&self) -> Option<usize> {
        self.chosen
    }
    /// Replaces the options, all enabled, keeping the choice if an option with its text is still
    /// there. A popup showing goes on showing what it did: what's chosen from it counts by its text,
    /// and if that's gone, nothing's chosen. Call through `Ui::update`.
    pub fn set_options(&mut self, options: Vec<String>) {
        let kept = self.chosen.and_then(|c| self.options.get(c));
        self.chosen = kept.and_then(|text| options.iter().position(|o| o == text));
        self.options = options;
        self.disabled.clear();
        self.laid_out = false;
    }
    /// Whether an option can be chosen. Call through `Ui::update`.
    pub fn set_option_enabled(&mut self, index: usize, enabled: bool) {
        self.disabled.retain(|at| *at != index);
        if !enabled {
            self.disabled.push(index);
        }
    }
    pub fn option_enabled(&self, index: usize) -> bool {
        index < self.options.len() && !self.disabled.contains(&index)
    }
    /// Which row of this select an option from an earlier list of its options is now, if it can
    /// still be chosen.
    pub(super) fn row_now(cx: &Cx, owner: AnyId, text: &str, was: usize) -> Option<usize> {
        if !cx.tree.valid(owner) {
            return None;
        }
        let widget = cx.tree.nodes[owner.index as usize].widget.as_deref()?;
        let select = (widget as &dyn Any).downcast_ref::<Self>()?;
        let same = select.options.get(was).is_some_and(|o| o == text);
        let row = if same { was } else { select.options.iter().position(|o| o == text)? };
        select.option_enabled(row).then_some(row)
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
        let popup = MenuPopup::choices(&self.options, |at| self.option_enabled(at), chosen, id, size.width);
        cx.open_popup(popup, Rect::new(0, 0, size.width, size.height));
    }
}
impl Widget for Select {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.laid_out = false;
        self.cut = None;
    }
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        if let (Some(tip), true) = (&self.tip, self.tip_words.is_empty()) {
            self.tip_words = tip.words(cx);
        }
        if !self.laid_out {
            self.laid_out = true;
            self.rtl = cx.direction() == crate::Dir::Rtl;
            self.name = cx.format(&self.label);
            let size = cx.theme().text_size;
            let placeholder = self.placeholder.as_ref().map(|message| cx.format(message));
            let (text, style) = cx.interface_text(size);
            let strut = text.layout("Mg", &style, None);
            let (mut wide, mut tall) = (0, strut.height());
            self.layouts = self
                .options
                .iter()
                .map(|option| {
                    let layout = text.layout(&clean::display(option), &style, None);
                    wide = wide.max(layout.width());
                    tall = tall.max(layout.height());
                    layout
                })
                .collect();
            self.placeholder_layout = placeholder.map(|words| {
                let layout = text.layout(&words, &style, None);
                wide = wide.max(layout.width());
                tall = tall.max(layout.height());
                layout
            });
            self.wide = cx.to_logical(wide);
            self.tall = cx.to_logical(tall);
        }
        let width = self.wide + PAD_X * 2 + ARROW;
        Size {
            width: self.widths.map_or(width, |(least, most)| width.clamp(least, most)),
            height: self.tall + PAD_Y * 2,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // Cut only if need be, with what shows now.
        let room = cx.to_physical(size.width.saturating_sub(PAD_X * 2 + ARROW));
        let shows = match self.chosen {
            Some(chosen) => self.layouts.get(chosen),
            None => self.placeholder_layout.as_ref(),
        };
        self.cut = None;
        if shows.is_some_and(|layout| layout.width() > room) {
            let words = match (self.chosen.and_then(|c| self.options.get(c)), &self.placeholder) {
                (Some(option), _) => Some(String::from(clean::display(option))),
                (None, Some(message)) => Some(cx.format(message)),
                (None, None) => None,
            };
            let size = cx.theme().text_size;
            let (text, style) = cx.interface_text(size);
            self.cut = words.map(|words| text.layout_truncated(&words, &style, room, Truncate::End).0);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (paper, face) = (cx.theme().paper, cx.theme().face);
        cx.bevel(Rect::new(0, 0, w, h), paper, true);
        let ink = cx.ink();
        let quiet = cx.theme().disabled_ink;
        let (shows, color) = match self.chosen {
            Some(chosen) => (self.layouts.get(chosen), ink),
            None => (self.placeholder_layout.as_ref(), quiet),
        };
        if let Some(layout) = self.cut.as_ref().or(shows) {
            let x = if self.rtl {
                w as i32 - PAD_X as i32 - cx.scale().logical(layout.width()) as i32
            } else {
                PAD_X as i32
            };
            cx.text(layout, x, PAD_Y as i32, color);
        }
        let x = if self.rtl { 1 } else { w as i32 - ARROW as i32 };
        cx.bevel(Rect::new(x, 1, ARROW - 1, h.saturating_sub(2)), face, false);
        let middle = x + ARROW as i32 / 2 - 1;
        let top = h as i32 / 2 - 2;
        let art = cx.art(middle - 3, top, 7, 4, Rect::new(x + 1, 2, ARROW.saturating_sub(3), h.saturating_sub(4)));
        for row in 0..4 {
            cx.fill_art(art, Rect::new(row, row, (7 - row * 2) as u32, 1), ink);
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
                let (options, disabled) = (&self.options, &self.disabled);
                let found = self.type_ahead.find(&cx.shared.intl, cx.shared.now, text, self.chosen, options.len(), |row| {
                    options.get(row).filter(|_| !disabled.contains(&row)).map(String::as_str)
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
    fn tooltip(&self) -> Option<&str> {
        (!self.tip_words.is_empty()).then_some(&self.tip_words)
    }
    fn baseline(&self, scale: Scale) -> Option<i32> {
        // What shows, which can be in a script with another baseline from the rest.
        let shows = self.chosen.and_then(|chosen| self.layouts.get(chosen)).or(self.placeholder_layout.as_ref()).or(self.layouts.first());
        shows.map(|l| scale.logical_floor(l.baseline()) + PAD_Y as i32)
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
            items: self
                .options
                .iter()
                .enumerate()
                .map(|(at, option)| Item {
                    role: Role::ListItem,
                    name: String::from(clean::display(option)),
                    state: State { selected: self.chosen == Some(at), ..State::default() },
                    enabled: self.option_enabled(at),
                    ..Item::default()
                })
                .collect(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(index) = *action
            && self.option_enabled(index)
        {
            let id = cx.id();
            cx.emit(Event::RowChosen(id, index));
        }
    }
}
