use super::check::{draw_check, draw_dot};
use super::label::Text;
use super::select::Select;
use super::type_ahead::TypeAhead;
use crate::{
    Action, AnyId, Cx, Dir, Event, Handled, InputEvent, Item, Key, Msg, PaintCx, Proposal, Rect, Role, ShortcutKey,
    Semantics, Size, State, Widget, m, widget::union,
};
use alloc::{string::String, vec::Vec};
use core::{any::Any, ops::Range};
use oscar_intl::Intl;
use oscar_text::{Direction, Style, TextLayout, clean};

const PAD_X: u32 = 10;
const PAD_Y: u32 = 3;
const SHORTCUT_GAP: u32 = 24;
/// The scrollbar of a menu too tall for its window.
const BAR: u32 = 12;
const MIN_THUMB: u32 = 16;
/// How far a notch of the wheel moves a menu.
const WHEEL: u32 = 54;
/// How much further in a menu's words start, leaving room for a mark before them, and where it goes.
const GUTTER: u32 = 6;
const MARK_INSET: u32 = 4;
const MARK_WIDTH: u32 = 7;
/// The arrow at the end of a line that opens another menu.
const ARROW: u32 = 4;
/// How far another menu lies over the menu it opened from.
const OVERLAP: i32 = 2;
/// A menu button's size.
const BUTTON: u32 = 22;

/// One line in a menu.
#[derive(Clone)]
pub enum MenuEntry {
    Item(MenuItem),
    /// A line that isn't the program's own words, such as a recent file, and its command.
    Plain(String, u32),
    Separator,
}

#[derive(Clone)]
pub struct MenuItem {
    /// In the program's own words, `&` before a letter makes it the item's access letter, shown
    /// underlined, and `&&` is an ampersand. Other text shows as it is.
    pub label: Text,
    /// Shown at the end of the line. The program handles the keys.
    pub shortcut: Option<Text>,
    /// Reported as `Event::Command` when chosen.
    pub command: u32,
    /// A disabled item draws so, and can't be highlighted or chosen.
    pub enabled: bool,
    pub checked: bool,
    /// Its mark is a dot, for one choice among several. The program keeps it to one.
    pub radio: bool,
    /// The menu it opens to the side. It's chosen by what's in there.
    pub submenu: Option<Vec<MenuEntry>>,
}
impl MenuItem {
    pub fn new(label: impl Into<Text>, command: u32) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            command,
            enabled: true,
            checked: false,
            radio: false,
            submenu: None,
        }
    }
    /// What to show at the end of the line, as [`primary_shortcut`] says it or in any other words.
    pub fn shortcut(mut self, shortcut: impl Into<Text>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn radio(mut self) -> Self {
        self.radio = true;
        self
    }
    pub fn submenu(mut self, entries: Vec<MenuEntry>) -> Self {
        self.submenu = Some(entries);
        self
    }
}

/// `message` with the primary modifier written as `key` says, if it's one of [`primary_shortcut`]'s.
fn primary_words(key: ShortcutKey, message: &Msg) -> Msg {
    let probe = "";
    match key {
        ShortcutKey::Command => message.clone(),
        ShortcutKey::Control if message.is(&m::shortcut(probe)) => message.reworded(&m::shortcut_ctrl(probe)),
        ShortcutKey::Control if message.is(&m::shortcut_shift(probe)) => message.reworded(&m::shortcut_ctrl_shift(probe)),
        ShortcutKey::Control => message.clone(),
    }
}

/// How to write the primary modifier and this key, for a menu item or a tooltip.
pub fn primary_shortcut(key: &str) -> Msg {
    m::shortcut(key)
}
/// How to write the primary modifier, Shift and this key.
pub fn primary_shift_shortcut(key: &str) -> Msg {
    m::shortcut_shift(key)
}

/// A shortcut's words. The marks that isolate a value aren't needed, since it reads left to right alone. A shortcut
/// from [`primary_shortcut`] names the key the window system says shortcuts are pressed with.
pub(super) fn shortcut_words(cx: &Cx, shortcut: &Text) -> String {
    let words = match shortcut {
        Text::Message(message) => cx.format(&primary_words(cx.shortcut_key(), message)),
        Text::Plain(text) => String::from(clean::display(text)),
    };
    words.replace(['\u{2068}', '\u{2069}'], "")
}

fn find_item(entries: &[MenuEntry], command: u32) -> Option<&MenuItem> {
    entries.iter().find_map(|entry| match entry {
        MenuEntry::Item(item) if item.command == command => Some(item),
        MenuEntry::Item(item) => item.submenu.as_deref().and_then(|sub| find_item(sub, command)),
        _ => None,
    })
}
/// Changes every item with this command, however deep.
fn change_items(entries: &mut [MenuEntry], command: u32, change: &impl Fn(&mut MenuItem)) {
    for entry in entries {
        if let MenuEntry::Item(item) = entry {
            if item.command == command {
                change(item);
            }
            if let Some(sub) = &mut item.submenu {
                change_items(sub, command, change);
            }
        }
    }
}

/// The popup showing, if it came from this control.
fn popup_of<'a>(cx: &'a mut Cx) -> Option<(u32, &'a mut MenuPopup)> {
    let owner = cx.id();
    let overlay = cx.shared.overlay?;
    let widget = cx.tree.nodes[overlay as usize].widget.as_deref_mut()?;
    let popup = (widget as &mut dyn Any).downcast_mut::<MenuPopup>()?;
    (popup.owner == Some(owner)).then_some((overlay, popup))
}
/// Keeps a menu that's open honest about a change to this control's items.
fn change_open(cx: &mut Cx, command: u32, change: impl Fn(&mut MenuItem)) {
    let Some((overlay, popup)) = popup_of(cx) else {
        return;
    };
    popup.change_items(command, &change);
    let rect = cx.tree.nodes[overlay as usize].rect;
    cx.shared.add_damage(rect);
    if popup_of(cx).is_some_and(|(_, popup)| popup.opener_disabled()) {
        close_open(cx);
    }
}
/// Closes this control's open menu, whose entries aren't there any more, so nothing in it can be chosen.
fn close_open(cx: &mut Cx) {
    if let Some((_, popup)) = popup_of(cx) {
        popup.panes.clear();
        cx.close_popup();
    }
}

/// An access letter as it's compared, without case, as the user's language has it.
#[allow(clippy::disallowed_methods)] // An access letter is one scalar, what one key types.
pub(crate) fn access_letter(intl: &Intl, letter: char) -> char {
    intl.lowercase(letter.encode_utf8(&mut [0; 4])).chars().next().unwrap_or(letter)
}

/// Text with its access letter taken out: what to show, the letter, and which bytes it is. An
/// access letter is one scalar, what one key types.
#[allow(clippy::disallowed_methods)]
fn access(intl: &Intl, text: &str) -> (String, Option<(char, Range<usize>)>) {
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
                    letter = Some((access_letter(intl, next), out.len()..out.len() + next.len_utf8()));
                }
                out.push(next);
            }
            None => {}
        }
    }
    (out, letter)
}

/// The line under an access letter, with the text's corner at a logical position.
fn underline(cx: &mut PaintCx, layout: &TextLayout, range: &Range<usize>, x: i32, y: i32, color: u32) {
    let line = cx.scale().line();
    for rect in layout.rects(range.clone()) {
        let bar = oscar_text::Bounds {
            y: (layout.baseline() + line as i32).max(rect.y),
            height: line,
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
    /// The item with this command, in any of the menus.
    pub fn item(&self, command: u32) -> Option<&MenuItem> {
        self.titles.iter().find_map(|t| find_item(&t.entries, command))
    }
    /// Enables or disables the items with this command. Call through `Ui::update`.
    pub fn set_enabled(&mut self, cx: &mut Cx, command: u32, enabled: bool) {
        for title in &mut self.titles {
            change_items(&mut title.entries, command, &|item| item.enabled = enabled);
        }
        change_open(cx, command, |item| item.enabled = enabled);
    }
    /// Checks or clears the items with this command. Call through `Ui::update`.
    pub fn set_checked(&mut self, cx: &mut Cx, command: u32, checked: bool) {
        for title in &mut self.titles {
            change_items(&mut title.entries, command, &|item| item.checked = checked);
        }
        change_open(cx, command, |item| item.checked = checked);
    }
    /// Replaces the entries of a menu, counting titles from the first, as for a list of recent files.
    /// If a menu is open, it closes. Call through `Ui::update`.
    pub fn set_entries(&mut self, cx: &mut Cx, menu: usize, entries: Vec<MenuEntry>) {
        if let Some(title) = self.titles.get_mut(menu) {
            title.entries = entries;
            close_open(cx);
        }
    }
    /// Replaces the entries of the menu that the item with this command opens. If a menu is open, it
    /// closes. Call through `Ui::update`.
    pub fn set_submenu(&mut self, cx: &mut Cx, command: u32, entries: Vec<MenuEntry>) {
        for title in &mut self.titles {
            change_items(&mut title.entries, command, &|item| item.submenu = Some(entries.clone()));
        }
        close_open(cx);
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
        let owner = cx.id();
        cx.open_popup_at(MenuPopup::menu_bar(menus, index, by_keyboard, owner), rect);
    }
}
impl Default for MenuBar {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for MenuBar {
    fn rescale(&mut self, _cx: &mut Cx) {
        for title in &mut self.titles {
            title.layout = None;
        }
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let size = cx.theme().text_size;
        let mut height = 0;
        for title in &mut self.titles {
            if title.layout.is_none() {
                let formatted = cx.format(&title.message);
                (title.text, title.letter) = access(cx.intl(), &formatted);
                let (text, style) = cx.interface_text(size);
                title.layout = Some(text.layout(&title.text, &style, None));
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
                .map_or(0, |l| cx.shared.scale.logical(l.width()))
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
        let items = self
            .titles
            .iter()
            .map(|title| Item {
                role: Role::Menu,
                name: title.text.clone(),
                enabled: true,
                rect: title.rect,
                ..Item::default()
            })
            .collect();
        Semantics {
            role: Role::MenuBar,
            items,
            ..Semantics::default()
        }
    }
}

/// A small button with three dots that opens a menu under itself, for what doesn't fit elsewhere.
/// Choosing an item reports its command number as `Event::Command`.
pub struct MenuButton {
    label: Msg,
    name: String,
    entries: Vec<MenuEntry>,
    pressed: bool,
}
impl MenuButton {
    /// `label` names it for tests and assistive technology, and when the pointer rests on it.
    pub fn new(label: Msg, entries: Vec<MenuEntry>) -> Self {
        Self {
            label,
            name: String::new(),
            entries,
            pressed: false,
        }
    }
    /// The item with this command.
    pub fn item(&self, command: u32) -> Option<&MenuItem> {
        find_item(&self.entries, command)
    }
    /// Enables or disables the items with this command. Call through `Ui::update`.
    pub fn set_enabled(&mut self, cx: &mut Cx, command: u32, enabled: bool) {
        change_items(&mut self.entries, command, &|item| item.enabled = enabled);
        change_open(cx, command, |item| item.enabled = enabled);
    }
    /// Checks or clears the items with this command. Call through `Ui::update`.
    pub fn set_checked(&mut self, cx: &mut Cx, command: u32, checked: bool) {
        change_items(&mut self.entries, command, &|item| item.checked = checked);
        change_open(cx, command, |item| item.checked = checked);
    }
    /// Replaces the menu's entries. If it's open, it closes. Call through `Ui::update`.
    pub fn set_entries(&mut self, cx: &mut Cx, entries: Vec<MenuEntry>) {
        self.entries = entries;
        close_open(cx);
    }
    fn open(&self, cx: &mut Cx, by_keyboard: bool) {
        let size = cx.size();
        let mut popup = MenuPopup::new(self.entries.clone(), Report::Commands, by_keyboard);
        popup.owner = Some(cx.id());
        cx.open_popup(popup, Rect::new(0, 0, size.width, size.height));
    }
}
impl Widget for MenuButton {
    fn measure(&mut self, cx: &mut Cx, _proposal: Proposal) -> Size {
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        Size {
            width: BUTTON,
            height: BUTTON,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let face = cx.theme().face;
        cx.bevel(Rect::new(0, 0, w, h), face, self.pressed);
        let ink = cx.ink();
        let (middle, y) = (w as i32 / 2 - 1, h as i32 / 2 - 1);
        let art = cx.art(middle - 5, y, 13, 3, Rect::new(1, 1, w.saturating_sub(2), h.saturating_sub(2)));
        for x in [0, 5, 10] {
            cx.fill_art(art, Rect::new(x, 0, 3, 3), ink);
        }
        if cx.focused() && w >= 6 && h >= 6 {
            cx.focus_ring(Rect::new(2, 2, w - 4, h - 4));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { .. } => {
                self.open(cx, false);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => Handled::Yes,
            InputEvent::Key {
                key: Key::Enter | Key::Down,
                ..
            }
            | InputEvent::Text(" ") => {
                self.open(cx, true);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn tooltip(&self) -> Option<&str> {
        Some(&self.name)
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Button,
            name: self.name.clone(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            self.open(cx, true);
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
    shortcut_text: String,
    shortcut: Option<TextLayout>,
    y: i32,
    height: u32,
}
impl Line {
    fn new(entry: MenuEntry) -> Self {
        Self {
            entry,
            text: String::new(),
            letter: None,
            layout: None,
            shortcut_text: String::new(),
            shortcut: None,
            y: 0,
            height: 0,
        }
    }
    /// Whether it can be highlighted and chosen.
    fn usable(&self) -> bool {
        match &self.entry {
            MenuEntry::Item(item) => item.enabled,
            MenuEntry::Plain(..) => true,
            MenuEntry::Separator => false,
        }
    }
    fn item(&self) -> Option<&MenuItem> {
        match &self.entry {
            MenuEntry::Item(item) => Some(item),
            _ => None,
        }
    }
    fn submenu(&self) -> Option<&Vec<MenuEntry>> {
        self.item().and_then(|item| item.submenu.as_ref())
    }
}

/// One menu showing: the first, or one opened to the side from a line of the one before.
struct Pane {
    lines: Vec<Line>,
    highlighted: Option<usize>,
    /// Where it is in the popup, in logical pixels. Its height is how much of it shows.
    rect: Rect,
    /// How much further in the words start, if any line here could have a mark.
    gutter: u32,
    /// The width the lines need, without a scrollbar.
    lines_width: u32,
    /// Every line's height together. A menu taller than it's allowed to be scrolls.
    content: u32,
    offset: u32,
}
impl Pane {
    fn new(entries: Vec<MenuEntry>, by_keyboard: bool) -> Self {
        let lines: Vec<Line> = entries.into_iter().map(Line::new).collect();
        let highlighted = lines.iter().position(Line::usable).filter(|_| by_keyboard);
        Self {
            lines,
            highlighted,
            rect: Rect::default(),
            gutter: 0,
            lines_width: 0,
            content: 0,
            offset: 0,
        }
    }
    /// Shapes the lines and works out its size, no taller than `most`.
    fn lay_out(&mut self, cx: &mut Cx, most: Option<u32>, least_width: u32) {
        let size = cx.theme().text_size;
        let scale = cx.scale();
        let (mut labels, mut keys, mut y) = (0u32, 0u32, 2i32);
        self.gutter = if self.lines.iter().any(|l| l.item().is_some()) { GUTTER } else { 0 };
        for line in &mut self.lines {
            line.y = y;
            match &line.entry {
                MenuEntry::Separator => {
                    line.height = 5;
                    y += 5;
                    continue;
                }
                MenuEntry::Item(item) => {
                    match &item.label {
                        Text::Message(message) => (line.text, line.letter) = access(cx.intl(), &cx.format(message)),
                        Text::Plain(text) => line.text = String::from(clean::display(text)),
                    }
                    line.shortcut_text = item.shortcut.as_ref().map_or(String::new(), |s| shortcut_words(cx, s));
                }
                MenuEntry::Plain(text, _) => line.text = String::from(clean::display(text)),
            }
            let (text, style) = cx.interface_text(size);
            let layout = text.layout(&line.text, &style, None);
            labels = labels.max(layout.width());
            line.height = scale.logical(layout.height()) + PAD_Y * 2;
            line.layout = Some(layout);
            if !line.shortcut_text.is_empty() {
                // Keys read the same way whatever the language around them.
                let keyed = Style {
                    direction: Direction::Ltr,
                    ..style
                };
                let layout = text.layout(&line.shortcut_text, &keyed, None);
                keys = keys.max(layout.width());
                line.shortcut = Some(layout);
            }
            if line.submenu().is_some() {
                keys = keys.max(scale.physical(ARROW));
            }
            y += line.height as i32;
        }
        let extra = if keys == 0 {
            0
        } else {
            SHORTCUT_GAP + scale.logical(keys)
        };
        self.lines_width = (scale.logical(labels) + extra + PAD_X * 2 + self.gutter).max(least_width);
        self.content = self
            .lines
            .last()
            .map_or(4, |l| (l.y + l.height as i32 + 2) as u32);
        self.fit(most);
    }
    /// Its size, no taller than `most`. What doesn't show, it scrolls.
    fn fit(&mut self, most: Option<u32>) {
        let view = most.map_or(self.content, |h| h.min(self.content));
        self.rect.w = self.lines_width + if self.content > view { BAR } else { 0 };
        self.rect.h = view;
        self.offset = self.offset.min(self.max_offset());
        self.reveal();
    }
    fn scrolls(&self) -> bool {
        self.content > self.rect.h
    }
    fn max_offset(&self) -> u32 {
        self.content.saturating_sub(self.rect.h)
    }
    /// Keeps the highlighted line in view.
    fn reveal(&mut self) {
        let Some(line) = self.highlighted.and_then(|at| self.lines.get(at)) else {
            return;
        };
        let (top, bottom) = (line.y.max(0) as u32, line.y.max(0) as u32 + line.height);
        if top < self.offset + 2 {
            self.offset = top.saturating_sub(2);
        } else if bottom + 2 > self.offset + self.rect.h {
            self.offset = (bottom + 2).saturating_sub(self.rect.h);
        }
        self.offset = self.offset.min(self.max_offset());
    }
    /// The scrollbar's thumb: its top and height.
    fn thumb(&self) -> (i32, u32) {
        let view = self.rect.h;
        let height = ((view as u64 * view as u64 / self.content.max(1) as u64) as u32)
            .max(MIN_THUMB)
            .min(view);
        let travel = (view - height) as u64;
        let y = self.offset as u64 * travel / self.max_offset().max(1) as u64;
        (y as i32, height)
    }
    /// Where the scrollbar is, across the pane.
    fn bar_x(&self, rtl: bool) -> i32 {
        if rtl {
            0
        } else {
            self.rect.w as i32 - BAR as i32
        }
    }
    fn on_bar(&self, x: i32, rtl: bool) -> bool {
        self.scrolls() && x >= self.bar_x(rtl) && x < self.bar_x(rtl) + BAR as i32
    }
    /// The line that can be used at this height in the pane.
    fn line_at(&self, y: i32) -> Option<usize> {
        let y = y + self.offset as i32;
        self.lines
            .iter()
            .position(|l| y >= l.y && y < l.y + l.height as i32 && l.usable())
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
            if self.lines[at].usable() {
                self.highlighted = Some(at);
                return;
            }
        }
    }
    fn paint(&self, cx: &mut PaintCx, rtl: bool) {
        let Rect { x: left, y: top, w, h } = self.rect;
        let (face, shadow, selection, selected_ink) = (
            cx.theme().face,
            cx.theme().shadow,
            cx.theme().selection,
            cx.theme().selection_ink,
        );
        let (ink, disabled_ink) = (cx.theme().ink, cx.theme().disabled_ink);
        cx.fill(self.rect, face);
        let scale = cx.scale();
        let scrolls = self.scrolls();
        // The lines keep clear of the scrollbar and the menu's edge.
        let room = w.saturating_sub(if scrolls { BAR } else { 0 });
        let start = left + if scrolls && rtl { BAR as i32 } else { 0 };
        let inside = Rect::new(start, top + 1, room, h.saturating_sub(2));
        let end = start + room as i32;
        let offset = self.offset as i32;
        let outer = cx.clip_to(self.rect);
        for (index, line) in self.lines.iter().enumerate() {
            let y = top + line.y - offset;
            if !cx.visible(Rect::new(left, y, w, line.height)) {
                continue;
            }
            if matches!(line.entry, MenuEntry::Separator) {
                cx.fill(Rect::new(start + 4, y + 2, room.saturating_sub(8), 1), shadow);
                continue;
            }
            let lit = self.highlighted == Some(index);
            if lit {
                cx.fill(
                    Rect::new(start + 2, y, room.saturating_sub(4), line.height).intersect(inside),
                    selection,
                );
            }
            let color = match (lit, line.usable()) {
                (true, _) => selected_ink,
                (false, true) => ink,
                (false, false) => disabled_ink,
            };
            let text_y = y + PAD_Y as i32;
            let middle = y + line.height as i32 / 2;
            if let Some(layout) = &line.layout {
                let inset = (PAD_X + self.gutter) as i32;
                let text_x = if rtl {
                    end - inset - scale.logical(layout.width()) as i32
                } else {
                    start + inset
                };
                cx.text_clipped(layout, text_x, text_y, color, inside);
                if let Some((_, range)) = &line.letter {
                    underline(cx, layout, range, text_x, text_y, color);
                }
            }
            if let Some(item) = line.item().filter(|item| item.checked) {
                let x = if rtl {
                    end - (MARK_INSET + MARK_WIDTH) as i32
                } else {
                    start + MARK_INSET as i32
                };
                let room = Rect::new(x - MARK_INSET as i32, y, MARK_INSET * 2 + MARK_WIDTH, line.height);
                if item.radio {
                    draw_dot(cx, x + 1, middle - 2, room, color);
                } else {
                    draw_check(cx, x, middle - 3, room, color);
                }
            }
            if let Some(layout) = &line.shortcut {
                let x = if rtl {
                    start + PAD_X as i32
                } else {
                    end - PAD_X as i32 - scale.logical_toward_zero(layout.width() as i32)
                };
                cx.text_clipped(layout, x, text_y, color, inside);
            }
            if line.submenu().is_some() {
                let x = if rtl {
                    start + PAD_X as i32
                } else {
                    end - (PAD_X + ARROW) as i32
                };
                let room = Rect::new(x - PAD_X as i32 / 2, y, ARROW + PAD_X, line.height);
                let art = cx.art(x, middle - 3, ARROW, 7, room);
                for step in 0..ARROW as i32 {
                    let column = if rtl { ARROW as i32 - 1 - step } else { step };
                    cx.fill_art(art, Rect::new(column, step, 1, (7 - step * 2) as u32), color);
                }
            }
        }
        if scrolls {
            let bar = left + self.bar_x(rtl);
            let (thumb_y, thumb_h) = self.thumb();
            let track = cx.theme().panel;
            cx.fill(Rect::new(bar, top, BAR, h), track);
            cx.bevel(Rect::new(bar, top + thumb_y, BAR, thumb_h), face, false);
        }
        // The edge goes last, over anything that scrolled under it.
        let light = cx.theme().light;
        let (right, bottom) = (left + w as i32 - 1, top + h as i32 - 1);
        cx.fill(Rect::new(left, top, w, 1), light);
        cx.fill(Rect::new(left, top, 1, h), light);
        cx.fill(Rect::new(left, bottom, w, 1), shadow);
        cx.fill(Rect::new(right, top, 1, h), shadow);
        cx.clip_end(outer);
    }
}

pub(super) struct MenuPopup {
    /// The menu, and any opened from it, each from the highlighted line of the one before.
    panes: Vec<Pane>,
    /// All of them together. What's between them isn't drawn, and a press there closes the menu.
    size: Size,
    least_width: u32,
    ready: bool,
    report: Report,
    /// Who opened it, to hear about changes to its items.
    owner: Option<AnyId>,
    /// The menu bar's menus, in window coordinates, and which this is, to go to the next with the
    /// arrow keys.
    menus: Vec<(Rect, Vec<MenuEntry>)>,
    at: usize,
    /// What the window has room for.
    window: (Option<u32>, Option<u32>),
    /// While dragging a scrollbar: its pane and where in the thumb the pointer took hold.
    drag: Option<(usize, i32)>,
    /// A press landed in no menu, and its release closes them.
    dismissing: bool,
    /// Where the pointer last was, in window coordinates, and which pane it was over.
    pointer: (i32, i32),
    over: Option<usize>,
    rtl: bool,
    type_ahead: TypeAhead,
}
impl MenuPopup {
    fn new(entries: Vec<MenuEntry>, report: Report, by_keyboard: bool) -> Self {
        Self {
            panes: alloc::vec![Pane::new(entries, by_keyboard)],
            size: Size::default(),
            least_width: 0,
            ready: false,
            report,
            owner: None,
            menus: Vec::new(),
            at: 0,
            window: (None, None),
            drag: None,
            dismissing: false,
            pointer: (-1, -1),
            over: None,
            rtl: false,
            type_ahead: TypeAhead::default(),
        }
    }
    fn menu_bar(menus: Vec<(Rect, Vec<MenuEntry>)>, at: usize, by_keyboard: bool, owner: AnyId) -> Self {
        let entries = menus.get(at).map(|m| m.1.clone()).unwrap_or_default();
        Self {
            menus,
            at,
            owner: Some(owner),
            ..Self::new(entries, Report::Commands, by_keyboard)
        }
    }
    /// A list to choose a row from, for a `Select` at least this wide.
    pub(super) fn choices(
        options: &[String],
        enabled: impl Fn(usize) -> bool,
        chosen: usize,
        owner: AnyId,
        least_width: u32,
    ) -> Self {
        let entries = options
            .iter()
            .enumerate()
            .map(|(index, text)| match enabled(index) {
                true => MenuEntry::Plain(text.clone(), index as u32),
                false => MenuEntry::Item(MenuItem::new(text.as_str(), index as u32).enabled(false)),
            })
            .collect();
        let mut popup = Self::new(entries, Report::Row(owner), false);
        popup.panes[0].highlighted = (chosen < options.len() && enabled(chosen)).then_some(chosen);
        popup.least_width = least_width;
        popup
    }
    fn change_items(&mut self, command: u32, change: &impl Fn(&mut MenuItem)) {
        for pane in &mut self.panes {
            for line in &mut pane.lines {
                change_items(core::slice::from_mut(&mut line.entry), command, change);
            }
            if pane.highlighted.is_some_and(|at| !pane.lines[at].usable()) {
                pane.highlighted = None;
            }
        }
        for menu in &mut self.menus {
            change_items(&mut menu.1, command, change);
        }
    }
    /// Whether a menu is open from a line that can't be used any more.
    fn opener_disabled(&self) -> bool {
        let opened = self.panes.len().saturating_sub(1);
        self.panes[..opened].iter().any(|pane| pane.highlighted.is_none())
    }
    /// The pane at this point in the popup, the topmost if they overlap.
    fn pane_at(&self, x: i32, y: i32) -> Option<usize> {
        self.panes.iter().rposition(|pane| pane.rect.contains(x, y))
    }
    /// Shows the panes as they are now, the popup covering them all. It's put back through the
    /// same path as any popup, since what shows it may have to make room.
    fn show_panes(&mut self, cx: &mut Cx) {
        let Some(bounds) = self.panes.iter().map(|p| p.rect).reduce(union) else {
            return;
        };
        for pane in &mut self.panes {
            pane.rect.x -= bounds.x;
            pane.rect.y -= bounds.y;
        }
        let (x, y) = cx.tree.origin(cx.node);
        let anchor = Rect::new(x + bounds.x, y + bounds.y, bounds.w, 0);
        let count = self.panes.len();
        let popup = Self {
            panes: core::mem::take(&mut self.panes),
            size: Size { width: bounds.w, height: bounds.h },
            least_width: self.least_width,
            ready: true,
            report: self.report,
            owner: self.owner,
            menus: core::mem::take(&mut self.menus),
            at: self.at,
            window: self.window,
            drag: None,
            dismissing: false,
            pointer: self.pointer,
            over: self.over.filter(|over| *over < count),
            rtl: self.rtl,
            type_ahead: core::mem::take(&mut self.type_ahead),
        };
        cx.open_popup_at(popup, anchor);
        cx.repaint();
    }
    /// Opens the menu this line has, beside the pane it's in: toward where the window reads to, or
    /// the other way if there's no room there.
    fn open_submenu(&mut self, cx: &mut Cx, pane: usize, line: usize, by_keyboard: bool) {
        let Some(entries) = self.panes[pane].lines.get(line).and_then(Line::submenu).cloned() else {
            return;
        };
        self.panes.truncate(pane + 1);
        let from = &mut self.panes[pane];
        from.highlighted = Some(line);
        from.reveal();
        let (parent, row) = (from.rect, from.lines[line].y - from.offset as i32);
        let mut sub = Pane::new(entries, by_keyboard);
        // What a window server has said, or else the window.
        let room = cx.popup_room().unwrap_or(Rect::new(
            0,
            0,
            self.window.0.unwrap_or(u32::MAX >> 1),
            self.window.1.unwrap_or(u32::MAX >> 1),
        ));
        sub.lay_out(cx, Some(room.h), 0);
        let (ox, oy) = cx.tree.origin(cx.node);
        let (right, bottom) = (room.x + room.w as i32, room.y + room.h as i32);
        let (w, h) = (sub.rect.w as i32, sub.rect.h as i32);
        let after = ox + parent.x + parent.w as i32 - OVERLAP;
        let before = ox + parent.x - w + OVERLAP;
        let x = if self.rtl {
            if before >= room.x { before } else { after }
        } else if after + w <= right {
            after
        } else {
            before
        };
        let x = x.clamp(room.x, (right - w).max(room.x));
        let y = (oy + parent.y + row - 2).clamp(room.y, (bottom - h).max(room.y));
        sub.rect.x = x - ox;
        sub.rect.y = y - oy;
        self.panes.push(sub);
        self.show_panes(cx);
    }
    /// Closes the menus opened from this one.
    fn close_above(&mut self, cx: &mut Cx, pane: usize) {
        self.panes.truncate(pane + 1);
        self.show_panes(cx);
    }
    /// A line was picked: it opens its menu, or it's the choice and all of this closes.
    fn choose(&mut self, cx: &mut Cx, pane: usize, index: usize) {
        let Some(line) = self.panes[pane].lines.get(index).filter(|l| l.usable()) else {
            return;
        };
        if line.submenu().is_some() {
            if pane + 1 == self.panes.len() || self.panes[pane].highlighted != Some(index) {
                self.open_submenu(cx, pane, index, false);
            }
            return;
        }
        let command = match &line.entry {
            MenuEntry::Item(item) => item.command,
            MenuEntry::Plain(_, command) => *command,
            MenuEntry::Separator => return,
        };
        // A select's options can change while this shows. What the user saw is what they chose.
        let row = match (&line.entry, self.report) {
            (MenuEntry::Plain(text, _), Report::Row(owner)) => Select::row_now(cx, owner, text, command as usize).map(|row| (owner, row)),
            _ => None,
        };
        match (self.report, row) {
            (Report::Commands, _) => cx.emit(Event::Command(command)),
            (Report::Row(_), Some((owner, row))) => cx.emit(Event::RowChosen(owner, row)),
            (Report::Row(_), None) => {}
        }
        cx.close_popup();
    }
    fn drag_to(&mut self, cx: &mut Cx, y: i32) {
        let Some((at, within)) = self.drag else {
            return;
        };
        let pane = &mut self.panes[at];
        let (_, height) = pane.thumb();
        let travel = pane.rect.h.saturating_sub(height).max(1) as i64;
        let top = (y - pane.rect.y - within) as i64;
        let moved = (top * pane.max_offset() as i64 / travel).clamp(0, pane.max_offset() as i64) as u32;
        if moved != pane.offset {
            pane.offset = moved;
            cx.repaint();
        }
    }
    /// Opens the menu beside this one on the menu bar.
    fn beside(&mut self, cx: &mut Cx, forward: bool) {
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
        if let Some(owner) = self.owner {
            cx.open_popup_at(MenuPopup::menu_bar(self.menus.clone(), at, true, owner), rect);
        }
    }
    /// Whether the pointer is on its way to the menu opened from this pane, across the lines between.
    fn heading_for(&self, pane: usize, x: i32, y: i32) -> bool {
        let (dx, dy) = (x - self.pointer.0, y - self.pointer.1);
        let toward = if self.panes[pane + 1].rect.x > self.panes[pane].rect.x { dx > 0 } else { dx < 0 };
        toward && dy.abs() <= dx.abs() * 2
    }
    fn hover(&mut self, cx: &mut Cx, x: i32, y: i32) {
        let (ox, oy) = cx.tree.origin(cx.node);
        let at = (ox + x, oy + y);
        let Some(pane) = self.pane_at(x, y) else {
            self.pointer = at;
            return;
        };
        self.over = Some(pane);
        let rect = self.panes[pane].rect;
        let (rx, ry) = (x - rect.x, y - rect.y);
        let on_bar = self.panes[pane].on_bar(rx, self.rtl);
        let line = if on_bar { None } else { self.panes[pane].line_at(ry) };
        if line == self.panes[pane].highlighted {
            self.pointer = at;
            return;
        }
        let opened = pane + 1 < self.panes.len();
        if opened && self.heading_for(pane, at.0, at.1) {
            self.pointer = at;
            return;
        }
        self.pointer = at;
        self.panes[pane].highlighted = line;
        let opens = line.is_some_and(|l| self.panes[pane].lines[l].submenu().is_some());
        match line.filter(|_| opens) {
            Some(line) => self.open_submenu(cx, pane, line, false),
            None if opened => self.close_above(cx, pane),
            None => cx.repaint(),
        }
    }
    /// A key's text among the lines of the topmost pane: its access letter, or the start of a line. No if it's
    /// neither, so that a key on a layout that isn't Latin gets looked for as its Latin one too.
    fn typed(&mut self, cx: &mut Cx, c: char) -> Handled {
        let top = self.panes.len() - 1;
        let letter = access_letter(cx.intl(), c);
        let lines = &self.panes[top].lines;
        let found = lines
            .iter()
            .position(|l| l.usable() && l.letter.as_ref().is_some_and(|(c, _)| *c == letter));
        if let Some(index) = found {
            self.choose_or_enter(cx, top, index);
            return Handled::Yes;
        }
        let mut buffer = [0u8; 4];
        let text: &str = c.encode_utf8(&mut buffer);
        let pane = &mut self.panes[top];
        let lines = &pane.lines;
        let found = self.type_ahead.find(&cx.shared.intl, cx.shared.now, text, pane.highlighted, lines.len(), |row| {
            lines.get(row).filter(|l| l.usable()).map(|l| l.text.as_str())
        });
        if found.is_none() {
            self.type_ahead.take_back(cx.intl(), text);
            return Handled::No;
        }
        pane.highlighted = found;
        pane.reveal();
        cx.repaint();
        Handled::Yes
    }
    /// What the keyboard does with a line: it goes into the line's menu, first line highlighted.
    fn choose_or_enter(&mut self, cx: &mut Cx, pane: usize, index: usize) {
        if self.panes[pane].lines.get(index).is_some_and(|l| l.usable() && l.submenu().is_some()) {
            self.open_submenu(cx, pane, index, true);
        } else {
            self.choose(cx, pane, index);
        }
    }
}
impl Widget for MenuPopup {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.window = (proposal.width, proposal.height);
        if !self.ready {
            self.ready = true;
            self.rtl = cx.direction() == Dir::Rtl;
            if let Some(pane) = self.panes.first_mut() {
                pane.lay_out(cx, proposal.height, self.least_width);
                self.size = Size { width: pane.rect.w, height: pane.rect.h };
            }
        } else if let ([pane], Some(most)) = (&mut self.panes[..], proposal.height) {
            // A window server may have cut it down.
            pane.fit(Some(most));
            self.size = Size { width: pane.rect.w, height: pane.rect.h };
        }
        self.size
    }
    fn arrange(&mut self, _cx: &mut Cx, size: Size) {
        self.size = size;
        if let [pane] = &mut self.panes[..] {
            pane.rect.w = size.width;
            pane.rect.h = size.height;
            pane.offset = pane.offset.min(pane.max_offset());
            pane.reveal();
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        for pane in &self.panes {
            pane.paint(cx, self.rtl);
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        if self.panes.is_empty() {
            return Handled::Yes;
        }
        let top = self.panes.len() - 1;
        match *event {
            InputEvent::PointerDown { x, y, .. } => {
                let Some(at) = self.pane_at(x, y) else {
                    self.dismissing = true;
                    cx.capture_pointer();
                    return Handled::Yes;
                };
                let pane = &self.panes[at];
                let (rx, ry) = (x - pane.rect.x, y - pane.rect.y);
                if pane.on_bar(rx, self.rtl) {
                    let (thumb, height) = pane.thumb();
                    let within = ry - thumb;
                    // A press off the thumb takes it by the middle, there.
                    let held = if within >= 0 && within < height as i32 { within } else { height as i32 / 2 };
                    self.drag = Some((at, held));
                    cx.capture_pointer();
                    self.drag_to(cx, y);
                }
                Handled::Yes
            }
            InputEvent::PointerMove { y, .. } if self.drag.is_some() => {
                self.drag_to(cx, y);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } if self.drag.is_some() => {
                self.drag = None;
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::PointerUp { .. } if self.dismissing => {
                cx.release_pointer();
                cx.close_popup();
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } => {
                self.hover(cx, x, y);
                Handled::Yes
            }
            InputEvent::PointerUp { x, y } => {
                if let Some(at) = self.pane_at(x, y) {
                    let pane = &self.panes[at];
                    let (rx, ry) = (x - pane.rect.x, y - pane.rect.y);
                    if !pane.on_bar(rx, self.rtl)
                        && let Some(index) = pane.line_at(ry)
                    {
                        self.choose(cx, at, index);
                    }
                }
                Handled::Yes
            }
            InputEvent::Wheel { delta } => {
                let pane = &mut self.panes[self.over.unwrap_or(top).min(top)];
                let moved = (pane.offset as i64 - delta as i64 * WHEEL as i64)
                    .clamp(0, pane.max_offset() as i64) as u32;
                if moved != pane.offset {
                    pane.offset = moved;
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::Key { key: key @ (Key::Down | Key::Up), .. } => {
                let pane = &mut self.panes[top];
                pane.step(key == Key::Down);
                pane.reveal();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::Key { key: key @ (Key::Home | Key::End), .. } => {
                let pane = &mut self.panes[top];
                let found = if key == Key::Home {
                    pane.lines.iter().position(Line::usable)
                } else {
                    pane.lines.iter().rposition(Line::usable)
                };
                if found.is_some() {
                    pane.highlighted = found;
                    pane.reveal();
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::Key { key: key @ (Key::Left | Key::Right), .. } => {
                // Into a menu goes the way the window reads, and back out the other way.
                if (key == Key::Right) != self.rtl {
                    let pane = &self.panes[top];
                    match pane.highlighted.filter(|at| pane.lines[*at].submenu().is_some()) {
                        Some(line) => self.open_submenu(cx, top, line, true),
                        None => self.beside(cx, true),
                    }
                } else if top > 0 {
                    self.close_above(cx, top - 1);
                } else {
                    self.beside(cx, false);
                }
                Handled::Yes
            }
            InputEvent::Key { key: Key::Escape, .. } if top > 0 => {
                self.close_above(cx, top - 1);
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::Enter, ..
            } => {
                // Held down, it chooses once.
                if let Some(index) = self.panes[top].highlighted.filter(|_| !cx.key_repeat()) {
                    self.choose_or_enter(cx, top, index);
                }
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::Character(c),
                ..
            } => {
                self.typed(cx, c)
            }
            _ => Handled::No,
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        let Action::Choose(wanted) = *action else {
            return;
        };
        // Counted as `semantics` lists them: every line but the separators.
        let mut spot = self.panes.iter().enumerate().flat_map(|(at, pane)| {
            let shown = pane.lines.iter().enumerate();
            shown.filter(|(_, l)| !matches!(l.entry, MenuEntry::Separator)).map(move |(index, _)| (at, index))
        });
        if let Some((pane, index)) = spot.nth(wanted) {
            self.choose(cx, pane, index);
        }
    }
    fn semantics(&self) -> Semantics {
        let mut items = Vec::new();
        for (at, pane) in self.panes.iter().enumerate() {
            for (index, line) in pane.lines.iter().enumerate() {
                if matches!(line.entry, MenuEntry::Separator) {
                    continue;
                }
                let lit = pane.highlighted == Some(index);
                items.push(Item {
                    role: Role::MenuItem,
                    name: line.text.clone(),
                    value: line.shortcut_text.clone(),
                    state: State {
                        checked: line.item().is_some_and(|item| item.checked),
                        selected: lit,
                        expanded: lit && line.submenu().is_some() && at + 1 < self.panes.len(),
                        ..State::default()
                    },
                    enabled: line.usable(),
                    rect: Rect::new(
                        pane.rect.x,
                        pane.rect.y + line.y - pane.offset as i32,
                        pane.rect.w,
                        line.height,
                    ),
                });
            }
        }
        let value = self
            .panes
            .last()
            .and_then(|pane| pane.highlighted.and_then(|at| pane.lines.get(at)))
            .map_or(String::new(), |l| l.text.clone());
        Semantics {
            role: Role::Menu,
            value,
            items,
            ..Semantics::default()
        }
    }
}
