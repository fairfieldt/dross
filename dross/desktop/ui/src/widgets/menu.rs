use crate::{
    AnyId, Cx, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::{string::String, vec::Vec};
use core::ops::Range;
use oscar_text::{Style, TextLayout};

const PAD_X: u32 = 10;
const PAD_Y: u32 = 3;
const SHORTCUT_GAP: u32 = 24;

/// One line in a menu.
#[derive(Clone)]
pub enum MenuEntry {
    Item(MenuItem),
    /// A line that isn't the program's own words, such as a suggested spelling, and its command.
    Plain(String, u32),
    Separator,
}

#[derive(Clone)]
pub struct MenuItem {
    /// `&` before a letter makes it the item's access letter, shown underlined. `&&` is an ampersand.
    pub label: Msg,
    /// Shown at the end of the line, for instance "Ctrl+S". The program handles the keys.
    pub shortcut: &'static str,
    /// Reported as `Event::Command` when chosen.
    pub command: u32,
}

/// Text with its access letter taken out: what to show, the letter, and which bytes it is.
fn access(text: &str) -> (String, Option<(char, Range<usize>)>) {
    let mut out = String::with_capacity(text.len());
    let mut letter = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('&') => out.push('&'),
            Some(next) => {
                if letter.is_none() {
                    let lower = next.to_lowercase().next().unwrap_or(next);
                    letter = Some((lower, out.len()..out.len() + next.len_utf8()));
                }
                out.push(next);
            }
            None => {}
        }
    }
    (out, letter)
}

fn interface_style<'a>(cx: &Cx, language: &'a str) -> Style<'a> {
    let base = cx.interface_style(cx.theme().text_size);
    Style {
        size: base.size,
        family: oscar_text::Family::Sans,
        direction: base.direction,
        align: base.align,
        locale: Some(language),
    }
}

/// The line under an access letter, with the text's corner at a logical position.
fn underline(cx: &mut PaintCx, layout: &TextLayout, range: &Range<usize>, x: i32, y: i32, color: u32) {
    let scale = cx.scale() as i32;
    for rect in layout.rects(range.clone()) {
        let bar = oscar_text::Bounds {
            y: (layout.baseline() + scale).max(rect.y),
            height: scale as u32,
            ..rect
        };
        cx.fill_physical(x, y, bar, color);
    }
}

struct Title {
    message: Msg,
    text: String,
    letter: Option<(char, Range<usize>)>,
    layout: Option<TextLayout>,
    entries: Vec<MenuEntry>,
    rect: Rect,
}

/// A row of menu titles. Choosing an item reports its command number as `Event::Command`. A title's
/// access letter opens it with Alt, and then the keyboard works the menu.
pub struct MenuBar {
    titles: Vec<Title>,
    height: u32,
}
impl MenuBar {
    pub fn new() -> Self {
        Self {
            titles: Vec::new(),
            height: 22,
        }
    }
    pub fn menu(mut self, title: Msg, entries: Vec<MenuEntry>) -> Self {
        self.titles.push(Title {
            message: title,
            text: String::new(),
            letter: None,
            layout: None,
            entries,
            rect: Rect::default(),
        });
        self
    }
    /// Every title, in window coordinates, with its entries.
    fn menus(&self, cx: &Cx) -> Vec<(Rect, Vec<MenuEntry>)> {
        let (x, y) = cx.tree.origin(cx.node);
        self.titles
            .iter()
            .map(|t| {
                let rect = Rect::new(x + t.rect.x, y + t.rect.y, t.rect.w, t.rect.h);
                (rect, t.entries.clone())
            })
            .collect()
    }
    fn open(&self, cx: &mut Cx, index: usize, by_keyboard: bool) {
        let menus = self.menus(cx);
        let Some(rect) = menus.get(index).map(|m| m.0) else {
            return;
        };
        cx.open_popup_at(MenuPopup::menu_bar(menus, index, by_keyboard), rect);
    }
}
impl Default for MenuBar {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for MenuBar {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let language = String::from(cx.intl().language());
        let style = interface_style(cx, &language);
        let mut height = 0;
        for title in &mut self.titles {
            if title.layout.is_none() {
                let formatted = cx.shared.intl.format(&title.message);
                (title.text, title.letter) = access(&formatted);
                title.layout = Some(cx.shared.text.layout(&title.text, &style, None));
            }
            height = height.max(title.layout.as_ref().map_or(0, |l| l.height()));
        }
        self.height = cx.to_logical(height) + PAD_Y * 2;
        Size {
            width: proposal.width.unwrap_or(0),
            height: self.height,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let rtl = cx.direction() == crate::Dir::Rtl;
        let mut x = 0i32;
        for title in &mut self.titles {
            let width = title
                .layout
                .as_ref()
                .map_or(0, |l| l.width())
                .div_ceil(cx.shared.scale)
                + PAD_X * 2;
            let at = if rtl {
                size.width as i32 - x - width as i32
            } else {
                x
            };
            title.rect = Rect::new(at, 0, width, size.height);
            x += width as i32;
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (face, shadow, ink) = (cx.theme().face, cx.theme().shadow, cx.ink());
        cx.fill(Rect::new(0, 0, w, h), face);
        cx.fill(Rect::new(0, h as i32 - 1, w, 1), shadow);
        for title in &self.titles {
            if let Some(layout) = &title.layout {
                let x = title.rect.x + PAD_X as i32;
                cx.text(layout, x, PAD_Y as i32, ink);
                if let Some((_, range)) = &title.letter {
                    underline(cx, layout, range, x, PAD_Y as i32, ink);
                }
            }
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        if let InputEvent::PointerDown { x, y, .. } = *event {
            if let Some(index) = self.titles.iter().position(|t| t.rect.contains(x, y)) {
                self.open(cx, index, false);
            }
            return Handled::Yes;
        }
        Handled::No
    }
    fn access_key(&mut self, cx: &mut Cx, letter: char) -> Handled {
        let found = self
            .titles
            .iter()
            .position(|t| t.letter.as_ref().is_some_and(|(c, _)| *c == letter));
        match found {
            Some(index) => {
                self.open(cx, index, true);
                Handled::Yes
            }
            None => Handled::No,
        }
    }
    fn semantics(&self) -> Semantics {
        let mut name = String::new();
        for title in &self.titles {
            name.push_str(&title.text);
            name.push(' ');
        }
        Semantics {
            role: Role::Menu,
            name: String::from(name.trim_end()),
            value: String::new(),
        }
    }
}

/// Shows a menu of commands at a point in this control. With `by_keyboard`, the first is already
/// highlighted, for Enter to choose; the mouse highlights as it goes.
pub fn open_context_menu(cx: &mut Cx, entries: Vec<MenuEntry>, x: i32, y: i32, by_keyboard: bool) {
    cx.open_popup(MenuPopup::new(entries, Report::Commands, by_keyboard), Rect::new(x, y, 0, 0));
}

/// Where a chosen line goes.
#[derive(Clone, Copy)]
enum Report {
    /// `Event::Command` with the line's command.
    Commands,
    /// `Event::RowChosen` from this control, with the line's command.
    Row(AnyId),
}

struct Line {
    entry: MenuEntry,
    text: String,
    letter: Option<(char, Range<usize>)>,
    layout: Option<TextLayout>,
    shortcut: Option<TextLayout>,
    y: i32,
    height: u32,
}

pub(super) struct MenuPopup {
    lines: Vec<Line>,
    highlighted: Option<usize>,
    width: u32,
    least_width: u32,
    ready: bool,
    report: Report,
    /// The menu bar's menus, in window coordinates, and which this is, to go to the next with the
    /// arrow keys.
    menus: Vec<(Rect, Vec<MenuEntry>)>,
    at: usize,
}
impl MenuPopup {
    fn new(entries: Vec<MenuEntry>, report: Report, by_keyboard: bool) -> Self {
        let lines: Vec<Line> = entries
            .into_iter()
            .map(|entry| Line {
                entry,
                text: String::new(),
                letter: None,
                layout: None,
                shortcut: None,
                y: 0,
                height: 0,
            })
            .collect();
        let highlighted = lines
            .iter()
            .position(|l| !matches!(l.entry, MenuEntry::Separator))
            .filter(|_| by_keyboard);
        Self {
            lines,
            highlighted,
            width: 0,
            least_width: 0,
            ready: false,
            report,
            menus: Vec::new(),
            at: 0,
        }
    }
    fn menu_bar(menus: Vec<(Rect, Vec<MenuEntry>)>, at: usize, by_keyboard: bool) -> Self {
        let entries = menus.get(at).map(|m| m.1.clone()).unwrap_or_default();
        Self {
            menus,
            at,
            ..Self::new(entries, Report::Commands, by_keyboard)
        }
    }
    /// A list to choose a row from, for a `Select` at least this wide.
    pub(super) fn choices(options: &[String], chosen: usize, owner: AnyId, least_width: u32) -> Self {
        let entries = options
            .iter()
            .enumerate()
            .map(|(index, text)| MenuEntry::Plain(text.clone(), index as u32))
            .collect();
        let mut popup = Self::new(entries, Report::Row(owner), false);
        popup.highlighted = (chosen < options.len()).then_some(chosen);
        popup.least_width = least_width;
        popup
    }
    fn line_at(&self, y: i32) -> Option<usize> {
        self.lines.iter().position(|l| {
            y >= l.y && y < l.y + l.height as i32 && !matches!(l.entry, MenuEntry::Separator)
        })
    }
    fn step(&mut self, forward: bool) {
        let count = self.lines.len();
        if count == 0 {
            return;
        }
        let mut at = self
            .highlighted
            .unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            at = if forward {
                (at + 1) % count
            } else {
                (at + count - 1) % count
            };
            if !matches!(self.lines[at].entry, MenuEntry::Separator) {
                self.highlighted = Some(at);
                return;
            }
        }
    }
    fn choose(&self, cx: &mut Cx, index: usize) {
        let command = match self.lines.get(index).map(|l| &l.entry) {
            Some(MenuEntry::Item(item)) => Some(item.command),
            Some(MenuEntry::Plain(_, command)) => Some(*command),
            _ => None,
        };
        if let Some(command) = command {
            cx.emit(match self.report {
                Report::Commands => Event::Command(command),
                Report::Row(owner) => Event::RowChosen(owner, command as usize),
            });
        }
        cx.close_popup();
    }
    /// Opens the menu beside this one on the menu bar.
    fn beside(&self, cx: &mut Cx, forward: bool) {
        let count = self.menus.len();
        if count < 2 {
            return;
        }
        let at = if forward {
            (self.at + 1) % count
        } else {
            (self.at + count - 1) % count
        };
        let rect = self.menus[at].0;
        cx.open_popup_at(MenuPopup::menu_bar(self.menus.clone(), at, true), rect);
    }
}
impl Widget for MenuPopup {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        if !self.ready {
            self.ready = true;
            let language = String::from(cx.intl().language());
            let style = interface_style(cx, &language);
            let (mut labels, mut keys, mut y) = (0u32, 0u32, 2i32);
            for line in &mut self.lines {
                line.y = y;
                let label = match &line.entry {
                    MenuEntry::Separator => {
                        line.height = 5;
                        None
                    }
                    MenuEntry::Item(item) => Some(cx.shared.intl.format(&item.label)),
                    MenuEntry::Plain(text, _) => {
                        line.text = text.clone();
                        Some(String::new())
                    }
                };
                if let Some(label) = label {
                    if !matches!(line.entry, MenuEntry::Plain(..)) {
                        (line.text, line.letter) = access(&label);
                    }
                    let layout = cx.shared.text.layout(&line.text, &style, None);
                    labels = labels.max(layout.width());
                    line.height = layout.height().div_ceil(cx.shared.scale) + PAD_Y * 2;
                    line.layout = Some(layout);
                    if let MenuEntry::Item(item) = &line.entry
                        && !item.shortcut.is_empty()
                    {
                        let keyed = Style {
                            direction: oscar_text::Direction::Ltr,
                            ..style
                        };
                        let layout = cx.shared.text.layout(item.shortcut, &keyed, None);
                        keys = keys.max(layout.width());
                        line.shortcut = Some(layout);
                    }
                }
                y += line.height as i32;
            }
            let scale = cx.shared.scale;
            let extra = if keys == 0 {
                0
            } else {
                SHORTCUT_GAP + keys.div_ceil(scale)
            };
            self.width = (labels.div_ceil(scale) + extra + PAD_X * 2).max(self.least_width);
        }
        let height = self
            .lines
            .last()
            .map_or(4, |l| (l.y + l.height as i32 + 2) as u32);
        Size {
            width: self.width,
            height,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (face, shadow, ink, selection, selected_ink) = (
            cx.theme().face,
            cx.theme().shadow,
            cx.ink(),
            cx.theme().selection,
            cx.theme().selection_ink,
        );
        cx.bevel(Rect::new(0, 0, w, h), face, false);
        let scale = cx.scale() as i32;
        for (index, line) in self.lines.iter().enumerate() {
            if matches!(line.entry, MenuEntry::Separator) {
                cx.fill(Rect::new(4, line.y + 2, w.saturating_sub(8), 1), shadow);
                continue;
            }
            let lit = self.highlighted == Some(index);
            if lit {
                cx.fill(
                    Rect::new(2, line.y, w.saturating_sub(4), line.height),
                    selection,
                );
            }
            let color = if lit { selected_ink } else { ink };
            if let Some(layout) = &line.layout {
                cx.text(layout, PAD_X as i32, line.y + PAD_Y as i32, color);
                if let Some((_, range)) = &line.letter {
                    underline(cx, layout, range, PAD_X as i32, line.y + PAD_Y as i32, color);
                }
            }
            if let Some(layout) = &line.shortcut {
                let x = w as i32 - PAD_X as i32 - layout.width() as i32 / scale;
                cx.text(layout, x, line.y + PAD_Y as i32, color);
            }
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerMove { y, .. } => {
                let line = self.line_at(y);
                if line != self.highlighted {
                    self.highlighted = line;
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerUp { y, .. } => {
                if let Some(index) = self.line_at(y) {
                    self.choose(cx, index);
                }
                Handled::Yes
            }
            InputEvent::Key { key: Key::Down, .. } => {
                self.step(true);
                cx.repaint();
                Handled::Yes
            }
            InputEvent::Key { key: Key::Up, .. } => {
                self.step(false);
                cx.repaint();
                Handled::Yes
            }
            InputEvent::Key { key: Key::Right, .. } => {
                self.beside(cx, true);
                Handled::Yes
            }
            InputEvent::Key { key: Key::Left, .. } => {
                self.beside(cx, false);
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::Enter, ..
            } => {
                if let Some(index) = self.highlighted {
                    self.choose(cx, index);
                }
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::Character(c),
                ..
            } => {
                let letter = c.to_lowercase().next().unwrap_or(c);
                let found = self
                    .lines
                    .iter()
                    .position(|l| l.letter.as_ref().is_some_and(|(c, _)| *c == letter));
                if let Some(index) = found {
                    self.choose(cx, index);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn semantics(&self) -> Semantics {
        let mut name = String::new();
        for line in self.lines.iter().filter(|l| !l.text.is_empty()) {
            name.push_str(&line.text);
            name.push(' ');
        }
        let value = self
            .highlighted
            .and_then(|at| self.lines.get(at))
            .map_or(String::new(), |l| l.text.clone());
        Semantics {
            role: Role::MenuItem,
            name: String::from(name.trim_end()),
            value,
        }
    }
}
