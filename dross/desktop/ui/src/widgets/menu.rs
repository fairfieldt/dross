use crate::{
    Cx, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::TextLayout;

const PAD_X: u32 = 10;
const PAD_Y: u32 = 3;
const SHORTCUT_GAP: u32 = 24;

/// One line in a menu.
#[derive(Clone)]
pub enum MenuEntry {
    Item(MenuItem),
    Separator,
}

#[derive(Clone)]
pub struct MenuItem {
    pub label: Msg,
    /// Shown at the end of the line, for instance "Ctrl+S". The program handles the keys.
    pub shortcut: &'static str,
    /// Reported as `Event::Command` when chosen.
    pub command: u32,
}

struct Title {
    message: Msg,
    text: String,
    layout: Option<TextLayout>,
    entries: Vec<MenuEntry>,
    rect: Rect,
}

/// A row of menu titles. Choosing an item reports its command number as `Event::Command`.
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
            layout: None,
            entries,
            rect: Rect::default(),
        });
        self
    }
}
impl Default for MenuBar {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for MenuBar {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let size = cx.theme().text_size;
        let language = String::from(cx.intl().language());
        let base = cx.interface_style(size);
        let style = oscar_text::Style {
            size: base.size,
            family: base.family,
            direction: base.direction,
            align: base.align,
            locale: Some(&language),
        };
        let mut height = 0;
        for title in &mut self.titles {
            if title.layout.is_none() {
                title.text = cx.shared.intl.format(&title.message);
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
                cx.text(layout, title.rect.x + PAD_X as i32, PAD_Y as i32, ink);
            }
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        if let InputEvent::PointerDown { x, y, .. } = *event {
            if let Some(title) = self.titles.iter().find(|t| t.rect.contains(x, y)) {
                let popup = MenuPopup::new(title.entries.clone());
                cx.open_popup(popup, title.rect);
            }
            return Handled::Yes;
        }
        Handled::No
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

struct Line {
    entry: MenuEntry,
    text: String,
    layout: Option<TextLayout>,
    shortcut: Option<TextLayout>,
    y: i32,
    height: u32,
}

struct MenuPopup {
    lines: Vec<Line>,
    highlighted: Option<usize>,
    width: u32,
    ready: bool,
}
impl MenuPopup {
    fn new(entries: Vec<MenuEntry>) -> Self {
        let lines = entries
            .into_iter()
            .map(|entry| Line {
                entry,
                text: String::new(),
                layout: None,
                shortcut: None,
                y: 0,
                height: 0,
            })
            .collect();
        Self {
            lines,
            highlighted: None,
            width: 0,
            ready: false,
        }
    }
    fn line_at(&self, y: i32) -> Option<usize> {
        self.lines.iter().position(|l| {
            y >= l.y && y < l.y + l.height as i32 && matches!(l.entry, MenuEntry::Item(_))
        })
    }
    fn step(&mut self, forward: bool) {
        let count = self.lines.len();
        let mut at = self
            .highlighted
            .unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            at = if forward {
                (at + 1) % count
            } else {
                (at + count - 1) % count
            };
            if matches!(self.lines[at].entry, MenuEntry::Item(_)) {
                self.highlighted = Some(at);
                return;
            }
        }
    }
    fn choose(&self, cx: &mut Cx, index: usize) {
        if let Some(Line {
            entry: MenuEntry::Item(item),
            ..
        }) = self.lines.get(index)
        {
            cx.emit(Event::Command(item.command));
        }
        cx.close_popup();
    }
}
impl Widget for MenuPopup {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        if !self.ready {
            self.ready = true;
            let size = cx.theme().text_size;
            let language = String::from(cx.intl().language());
            let base = cx.interface_style(size);
            let style = oscar_text::Style {
                size: base.size,
                family: base.family,
                direction: base.direction,
                align: base.align,
                locale: Some(&language),
            };
            let (mut labels, mut keys, mut y) = (0u32, 0u32, 2i32);
            for line in &mut self.lines {
                line.y = y;
                match &line.entry {
                    MenuEntry::Separator => line.height = 5,
                    MenuEntry::Item(item) => {
                        line.text = cx.shared.intl.format(&item.label);
                        let layout = cx.shared.text.layout(&line.text, &style, None);
                        labels = labels.max(layout.width());
                        line.height = layout.height().div_ceil(cx.shared.scale) + PAD_Y * 2;
                        line.layout = Some(layout);
                        if !item.shortcut.is_empty() {
                            let keyed = oscar_text::Style {
                                direction: oscar_text::Direction::Ltr,
                                ..style
                            };
                            let layout = cx.shared.text.layout(item.shortcut, &keyed, None);
                            keys = keys.max(layout.width());
                            line.shortcut = Some(layout);
                        }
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
            self.width = labels.div_ceil(scale) + extra + PAD_X * 2;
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
            InputEvent::Key {
                key: Key::Enter, ..
            } => {
                if let Some(index) = self.highlighted {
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
        Semantics {
            role: Role::MenuItem,
            name: String::from(name.trim_end()),
            value: String::new(),
        }
    }
}
