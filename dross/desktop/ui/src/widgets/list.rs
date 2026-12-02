//! Rows to choose from, usually inside a `Scroll`: flat, with kinds and depth rather than nested
//! controls. A program rebuilds all its rows whenever it likes and says which row is which by key:
//! what's selected, where the list is scrolled to and what's already shaped follow the key.
//!
//! Only rows that show are shaped, when they first do, so a long list costs little more than a short
//! one. Until then a row's height is a guess, which is right for most rows, and the scrollbar settles
//! as more of them are seen. The guess is what lets a row be replaced, or the width change, for nothing.
use super::{Icon, document::chevron, tool::draw_icon, type_ahead::TypeAhead};
use crate::{
    Action, Anchor, Cx, Dir, Event, Handled, InputEvent, Item, Key, Mods, Msg, PaintCx, Proposal, Rect,
    Role, Scale, Semantics, Size, State, Widget, m,
};
use alloc::{string::String, vec, vec::Vec};
use core::ops::Range;
use oscar_text::{Align as TextAlign, RichLayout, Span, TextLayout, clean};

const PAD_X: u32 = 8;
const PAD_Y: u32 = 3;
const INDENT: u32 = 16;
const MOST_DEPTH: u32 = 8;
const CHEVRON: u32 = 14;
const DOT: u32 = 8;
const ICON: u32 = 16;
const MARK_GAP: u32 = 4;
const TAIL_GAP: u32 = 6;
const BADGE_PAD: u32 = 5;
const DETAIL_SMALLER: u32 = 2;

/// What a row is, which says what it does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowKind {
    /// Can be selected.
    #[default]
    Item,
    /// Names the rows below it. Keys skip it and it can't be selected.
    Heading,
    /// Opens and closes what's below it, which the program does when it hears `Event::RowToggled`. With
    /// `chevron_only`, only its chevron does that, and the rest of it is an `Item`.
    Disclosure { open: bool, chevron_only: bool },
    /// Runs something, such as "Load more", with `Event::RowActivated`. What's selected stays.
    Action,
    /// Says something, such as "No items." Keys skip it and it can't be selected.
    Message,
}

/// A small picture before a row's title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Dot(u32),
    Icon(Icon, u32),
    /// Nothing, in the room of a dot, so that a title lines up with those that have one.
    NoDot,
}

/// A line of quieter text, parts of which can have a color.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichLine {
    pub text: String,
    pub spans: Vec<Span>,
}
impl RichLine {
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds content, in the line's own quiet color if `color` is `None`.
    pub fn push(mut self, text: &str, color: Option<u32>) -> Self {
        let start = self.text.len();
        self.text.push_str(&clean::display(text));
        if color.is_some() {
            self.spans.push(Span { range: start..self.text.len(), color, ..Span::default() });
        }
        self
    }
}
impl From<&str> for RichLine {
    fn from(text: &str) -> Self {
        Self::new().push(text, None)
    }
}
impl From<String> for RichLine {
    fn from(text: String) -> Self {
        Self::new().push(&text, None)
    }
}

/// One row of a list. Its text is content, not the program's words: a program formats its own words
/// first, and anything hostile is drawn harmlessly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRow {
    /// Which row this is, from one `set_rows` to the next. Unique within a list.
    pub key: String,
    pub kind: RowKind,
    /// Levels of indent.
    pub depth: u8,
    pub mark: Option<Mark>,
    /// Leaves room for a chevron, so that a row lines up with the disclosures beside it.
    pub chevron_room: bool,
    pub title: String,
    pub title_bold: bool,
    /// How many lines of the title show, the last cut short if there's more. 0 shows them all.
    pub title_lines: u8,
    /// At the far end of the first line, quietly: an age, or a heading's count.
    pub trailing: String,
    /// A number in a pill at the far end.
    pub badge: Option<u32>,
    pub detail: Vec<RichLine>,
    /// How many lines of detail show, however they wrap. 0 shows them all.
    pub detail_lines: u8,
    /// Shown when the pointer rests on the row, if it isn't empty.
    pub tooltip: String,
}
impl Default for ListRow {
    fn default() -> Self {
        Self {
            key: String::new(),
            kind: RowKind::Item,
            depth: 0,
            mark: None,
            chevron_room: false,
            title: String::new(),
            title_bold: false,
            title_lines: 1,
            trailing: String::new(),
            badge: None,
            detail: Vec::new(),
            detail_lines: 1,
            tooltip: String::new(),
        }
    }
}
impl ListRow {
    fn of(kind: RowKind, key: impl Into<String>, title: impl Into<String>) -> Self {
        Self { key: key.into(), kind, title: title.into(), ..Self::default() }
    }
    pub fn item(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self::of(RowKind::Item, key, title)
    }
    pub fn heading(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self::of(RowKind::Heading, key, title)
    }
    pub fn disclosure(key: impl Into<String>, title: impl Into<String>, open: bool) -> Self {
        Self::of(RowKind::Disclosure { open, chevron_only: false }, key, title)
    }
    pub fn action(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self::of(RowKind::Action, key, title)
    }
    pub fn message(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self::of(RowKind::Message, key, title)
    }
    /// For a disclosure: only its chevron opens it, and the rest of it can be selected.
    pub fn chevron_only(mut self) -> Self {
        if let RowKind::Disclosure { open, .. } = self.kind {
            self.kind = RowKind::Disclosure { open, chevron_only: true };
        }
        self
    }
    pub fn depth(mut self, depth: u8) -> Self {
        self.depth = depth;
        self
    }
    pub fn mark(mut self, mark: Mark) -> Self {
        self.mark = Some(mark);
        self
    }
    pub fn chevron_room(mut self) -> Self {
        self.chevron_room = true;
        self
    }
    pub fn bold(mut self) -> Self {
        self.title_bold = true;
        self
    }
    pub fn title_lines(mut self, lines: u8) -> Self {
        self.title_lines = lines;
        self
    }
    pub fn trailing(mut self, text: impl Into<String>) -> Self {
        self.trailing = text.into();
        self
    }
    pub fn badge(mut self, count: u32) -> Self {
        self.badge = Some(count);
        self
    }
    /// Adds a line of detail.
    pub fn detail(mut self, line: impl Into<RichLine>) -> Self {
        self.detail.push(line.into());
        self
    }
    pub fn detail_lines(mut self, lines: u8) -> Self {
        self.detail_lines = lines;
        self
    }
    pub fn tooltip(mut self, text: impl Into<String>) -> Self {
        self.tooltip = text.into();
        self
    }
    /// Whether the keyboard stops here.
    fn stops(&self) -> bool {
        !matches!(self.kind, RowKind::Heading | RowKind::Message)
    }
    fn selectable(&self) -> bool {
        matches!(self.kind, RowKind::Item | RowKind::Disclosure { chevron_only: true, .. })
    }
    /// The role that says what this row is in semantics.
    fn role(&self) -> Role {
        match self.kind {
            RowKind::Item => Role::ListItem,
            RowKind::Heading => Role::Heading,
            RowKind::Disclosure { .. } => Role::Disclosure,
            RowKind::Action => Role::Button,
            RowKind::Message => Role::Label,
        }
    }
    /// The distance from the row's start edge to its chevron.
    fn indent(&self) -> u32 {
        PAD_X + (self.depth as u32).min(MOST_DEPTH) * INDENT
    }
    /// The room before its mark for a chevron.
    fn chevron_width(&self) -> u32 {
        if self.chevron_room || matches!(self.kind, RowKind::Disclosure { .. }) { CHEVRON } else { 0 }
    }
    /// The distance from the row's start edge to its text.
    fn lead(&self) -> u32 {
        let chevron = self.chevron_width();
        let mark = match self.mark {
            Some(Mark::Dot(_) | Mark::NoDot) => DOT + MARK_GAP,
            Some(Mark::Icon(..)) => ICON + MARK_GAP,
            None => 0,
        };
        self.indent() + chevron + mark
    }
}

/// A row and what's been worked out for it.
struct Laid {
    row: ListRow,
    /// Stays the same while the key does, so that a place in the list can name it.
    id: u64,
    title: Option<RichLayout>,
    detail: Option<Vec<RichLayout>>,
    trailing: Option<TextLayout>,
    badge: Option<TextLayout>,
    /// The list's width when this was last made to fit. Otherwise its height is a guess.
    fitted: u32,
    /// In logical pixels.
    title_room: u32,
    detail_room: u32,
    y: u32,
    height: u32,
}
impl Laid {
    /// The row a key had, with this new content: what's the same needs no shaping again.
    fn following(row: ListRow, was: &mut Laid) -> Self {
        let same = row == was.row;
        // A single line is shaped differently from what wraps.
        let one_title = (row.title_lines == 1) == (was.row.title_lines == 1);
        let one_detail = (row.detail_lines == 1) == (was.row.detail_lines == 1);
        let same_title = one_title && row.title == was.row.title && row.title_bold == was.row.title_bold;
        Self {
            id: was.id,
            title: if same_title { was.title.take() } else { None },
            detail: if one_detail && row.detail == was.row.detail { was.detail.take() } else { None },
            trailing: if row.trailing == was.row.trailing { was.trailing.take() } else { None },
            badge: if row.badge == was.row.badge { was.badge.take() } else { None },
            fitted: if same { was.fitted } else { 0 },
            title_room: was.title_room,
            detail_room: was.detail_room,
            y: 0,
            height: was.height,
            row,
        }
    }
}

/// Rows that can be chosen. Events say which row by its index, and that index is right when
/// `Ui::wait` returns the event, even if the rows were replaced after it was raised: read the key
/// with [`List::key_of`] then, before changing the rows, and keep the key, not the index.
pub struct List {
    label: Option<Msg>,
    name: String,
    role: Role,
    rows: Vec<Laid>,
    next_id: u64,
    /// The row selected: by key, so it comes back if a filter takes the row away and returns it.
    selected_key: Option<String>,
    selected: Option<usize>,
    /// Where the keyboard is, when that isn't the selected row, as on an `Action`.
    cursor: Option<usize>,
    /// The row to bring into view once things have their places.
    reveal: Option<String>,
    /// The row last pressed, so that a double click only counts on the same row.
    pressed: Option<String>,
    /// Whether the keyboard, not a press, last chose a row.
    keyed: bool,
    /// What's been typed lately, unless letters are for the program.
    type_ahead: Option<TypeAhead>,
    /// What shows, in this control's heights.
    view: Range<u32>,
    width: u32,
    height: u32,
    rtl: bool,
    scale: Scale,
    /// The least height of a line of title and of detail, which is what's guessed.
    line: u32,
    small_line: u32,
    /// The least height a row is given, whatever is in it. Zero, which is what every list
    /// that says nothing has, leaves a row the height of its own content.
    row_least: u32,
    /// How far down those lines their baselines run, in physical pixels.
    baselines: (i32, i32),
    ellipsis: Option<TextLayout>,
    small_ellipsis: Option<TextLayout>,
}
impl List {
    pub fn new() -> Self {
        Self {
            label: None,
            name: String::new(),
            role: Role::List,
            rows: Vec::new(),
            next_id: 1,
            selected_key: None,
            selected: None,
            cursor: None,
            reveal: None,
            pressed: None,
            keyed: false,
            type_ahead: Some(TypeAhead::default()),
            view: 0..0,
            width: 0,
            height: 0,
            rtl: false,
            scale: Scale::ONE,
            line: 0,
            small_line: 0,
            row_least: 0,
            baselines: (0, 0),
            ellipsis: None,
            small_ellipsis: None,
        }
    }
    /// What the list is for, for tests and assistive technology.
    pub fn label(mut self, label: Msg) -> Self {
        self.label = Some(label);
        self
    }
    /// Letters go to the program, for a window that uses them as shortcuts, instead of finding rows.
    pub fn without_type_ahead(mut self) -> Self {
        self.type_ahead = None;
        self
    }
    /// Gives every row at least this much height, in logical pixels, so that a list a thumb is
    /// aimed at has rows a thumb hits. A row whose own content is taller is left that tall: this
    /// is a floor, never a ceiling.
    pub fn row_least(mut self, height: u32) -> Self {
        self.row_least = height;
        self
    }
    /// Its rows are the window's parts, to go between: it says so to tests and assistive technology.
    pub fn navigation(mut self) -> Self {
        self.role = Role::Navigation;
        self
    }

    /// Replaces the rows. Rows are matched by key, so what's already shaped stays with what didn't
    /// change, what's selected stays selected, and what's at the top of the view stays there. Events
    /// waiting to be read follow their rows too, and go if their rows did. Call through `Ui::update`.
    pub fn set_rows(&mut self, cx: &mut Cx, rows: Vec<ListRow>) {
        self.prepare(cx);
        let mut old = core::mem::take(&mut self.rows);
        let mut by_key: Vec<u32> = (0..old.len() as u32).collect();
        by_key.sort_unstable_by(|a, b| old[*a as usize].row.key.cmp(&old[*b as usize].row.key));
        // Where each old row went.
        let mut moved: Vec<Option<usize>> = vec![None; old.len()];
        self.rows.reserve(rows.len());
        for (at, row) in rows.into_iter().enumerate() {
            let found = by_key
                .binary_search_by(|o| old[*o as usize].row.key.as_str().cmp(&row.key))
                .ok()
                .map(|o| by_key[o] as usize)
                .filter(|was| moved[*was].is_none());
            let laid = match found {
                Some(was) => {
                    moved[was] = Some(at);
                    Laid::following(row, &mut old[was])
                }
                None => self.laid(row),
            };
            self.rows.push(laid);
        }
        self.hold_top(cx, &old, &moved);
        follow_events(cx, &moved);
        self.cursor = self.cursor.and_then(|at| moved.get(at).copied().flatten());
        self.find_selected();
        self.stack();
    }
    fn laid(&mut self, row: ListRow) -> Laid {
        let id = self.next_id;
        self.next_id += 1;
        let height = self.guess(&row);
        Laid {
            row,
            id,
            title: None,
            detail: None,
            trailing: None,
            badge: None,
            fitted: 0,
            title_room: 0,
            detail_room: 0,
            y: 0,
            height,
        }
    }
    /// Keeps what's at the top of the view there: the first row at or below it that's still here. If
    /// none of what was there is, this is a different list as far as the user can tell, so it starts
    /// from its top.
    fn hold_top(&self, cx: &mut Cx, old: &[Laid], moved: &[Option<usize>]) {
        let Some(view) = cx.view_rect().filter(|view| view.y > 0) else {
            return;
        };
        let top = view.y as u32;
        let first = old.partition_point(|l| l.y + l.height <= top);
        match (first..old.len()).find(|at| moved[*at].is_some()).map(|at| &old[at]) {
            Some(row) => cx.hold_scroll(Anchor { section: row.id, block: 0, byte: row.y + row.height - top }),
            None if moved.iter().all(Option::is_none) => cx.scroll_by(-view.y),
            None => {}
        }
    }
    fn find_selected(&mut self) {
        let key = self.selected_key.as_deref();
        self.selected = key.and_then(|key| self.rows.iter().position(|l| l.row.key == key && l.row.selectable()));
    }
    /// Highlights the row with this key, now or when it arrives, without moving the view. Raises no
    /// event. Call through `Ui::update`.
    pub fn select_key(&mut self, key: &str) {
        self.selected_key = Some(String::from(key));
        self.find_selected();
        self.cursor = None;
    }
    /// Highlights nothing. Call through `Ui::update`.
    pub fn clear_selection(&mut self) {
        self.selected_key = None;
        self.selected = None;
        self.cursor = None;
    }
    /// Scrolls the row with this key into view, once it's laid out. Call through `Ui::update`.
    pub fn ensure_visible(&mut self, cx: &mut Cx, key: &str) {
        self.reveal = Some(String::from(key));
        cx.relayout();
    }
    /// The index of the row selected and showing, if any.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn selected_key(&self) -> Option<&str> {
        self.selected.and_then(|at| self.key_of(at))
    }
    /// Whether the keyboard chose the row last chosen, so that it's still moving through the list.
    pub fn chosen_by_key(&self) -> bool {
        self.keyed
    }
    /// The key of the row at this index, as an event reports it.
    pub fn key_of(&self, row: usize) -> Option<&str> {
        self.rows.get(row).map(|l| l.row.key.as_str())
    }
    pub fn row(&self, row: usize) -> Option<&ListRow> {
        self.rows.get(row).map(|l| &l.row)
    }
    /// The keys of the rows the user can see, as of the last layout.
    pub fn visible_keys(&self) -> Vec<&str> {
        let view = &self.view;
        let first = self.rows.partition_point(|l| l.y + l.height <= view.start);
        let shown = self.rows[first..].iter().take_while(|l| l.y < view.end);
        shown.map(|l| l.row.key.as_str()).collect()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    /// How many rows have been shaped, to show what a long list costs.
    pub fn shaped(&self) -> usize {
        self.rows.iter().filter(|l| l.title.is_some()).count()
    }

    /// What doesn't depend on the rows.
    fn prepare(&mut self, cx: &mut Cx) {
        if self.ellipsis.is_some() {
            return;
        }
        if let Some(label) = &self.label {
            self.name = cx.format(label);
        }
        self.rtl = cx.direction() == Dir::Rtl;
        self.scale = cx.scale();
        let size = cx.theme().text_size;
        let sample = strut_for(cx.intl().language());
        let (text, style) = cx.content_text(size);
        let strut = text.layout(sample, &style, None);
        self.ellipsis = Some(text.layout("…", &style, None));
        let (height, baseline) = (strut.height(), strut.baseline());
        let (text, style) = cx.content_text(size.saturating_sub(DETAIL_SMALLER));
        let small_strut = text.layout(sample, &style, None);
        self.small_ellipsis = Some(text.layout("…", &style, None));
        let (small_height, small_baseline) = (small_strut.height(), small_strut.baseline());
        self.line = cx.to_logical(height);
        self.small_line = cx.to_logical(small_height);
        self.baselines = (baseline, small_baseline);
    }
    /// A row's height before it's shaped, which is right unless it wraps less or more than its limit.
    fn guess(&self, row: &ListRow) -> u32 {
        let details = match row.detail_lines as usize {
            0 => row.detail.len(),
            most => row.detail.len().min(most),
        };
        let text = self.line * (row.title_lines as u32).max(1) + self.small_line * details as u32;
        let least = if matches!(row.mark, Some(Mark::Icon(..))) { ICON } else { 0 };
        (text.max(least) + PAD_Y * 2).max(self.row_least)
    }
    /// Puts the rows one below another.
    fn stack(&mut self) {
        let mut y = 0;
        for laid in &mut self.rows {
            laid.y = y;
            y += laid.height;
        }
        self.height = y;
    }
    fn at(&self, y: i32) -> Option<usize> {
        let y = u32::try_from(y).ok()?;
        let at = self.rows.partition_point(|l| l.y + l.height <= y);
        self.rows.get(at).filter(|l| y >= l.y).map(|_| at)
    }
    /// Shapes what a row hasn't got and fits it to the width. True if its height changed.
    fn fit(&mut self, cx: &mut Cx, at: usize) -> bool {
        let width = self.width;
        let scale = self.scale;
        let rtl = self.rtl;
        let (line_height, small_line, baselines) = (self.line, self.small_line, self.baselines);
        let wide = |layout: &Option<TextLayout>| scale.logical(layout.as_ref().map_or(0, TextLayout::width));
        let (ellipsis, small_ellipsis) = (wide(&self.ellipsis), wide(&self.small_ellipsis));
        let laid = &mut self.rows[at];
        if laid.fitted == width && laid.title.is_some() {
            return false;
        }
        let size = cx.theme().text_size;
        let small = size.saturating_sub(DETAIL_SMALLER);
        if let (None, Some(count)) = (&laid.badge, laid.row.badge) {
            let count = cx.format(&m::count(count as i64));
            let (text, style) = cx.interface_text(small);
            laid.badge = Some(text.layout(&count, &style, None));
        }
        if laid.trailing.is_none() && !laid.row.trailing.is_empty() {
            let (text, style) = cx.interface_text(small);
            laid.trailing = Some(text.layout(&clean::display(&laid.row.trailing), &style, None));
        }
        let row = &laid.row;
        let room = width.saturating_sub(row.lead() + PAD_X);
        // Each part at the far end takes its width and a gap.
        let tail = laid.badge.as_ref().map_or(0, |badge| badge_width(badge, scale) + TAIL_GAP)
            + laid.trailing.as_ref().map_or(0, |trailing| scale.logical(trailing.width()) + TAIL_GAP);
        // A single line is cut where it's drawn, so a new width costs it nothing and it shows all that
        // fits. Lines that wrap keep room for an ellipsis on their last, if they have a limit.
        let keep = |lines: u8, ellipsis: u32| if lines > 1 { ellipsis } else { 0 };
        let title_room = room.saturating_sub(tail + keep(row.title_lines, ellipsis)).max(8);
        let detail_room = room.saturating_sub(keep(row.detail_lines, small_ellipsis)).max(8);
        let wrap = |lines: u8, room: u32| (lines != 1).then_some(scale.physical(room));
        let (title_wrap, detail_wrap) = (wrap(row.title_lines, title_room), wrap(row.detail_lines, detail_room));
        if laid.title.is_none() {
            let title = clean::display(&row.title);
            let bold = [Span { range: 0..title.len(), bold: true, ..Span::default() }];
            let spans: &[Span] = if row.title_bold { &bold } else { &[] };
            let (text, style) = cx.content_text(size);
            let mut layout = text.layout_rich(&title, &style, spans, title_wrap);
            layout.set_align(hug(layout.is_rtl(), rtl));
            laid.title = Some(layout);
        } else if title_wrap.is_some()
            && laid.title_room != title_room
            && let Some(title) = &mut laid.title
        {
            title.rewrap(title_wrap);
        }
        if laid.detail.is_none() {
            let (text, style) = cx.content_text(small);
            let lines = laid.row.detail.iter().map(|line| {
                let mut layout = text.layout_rich(&line.text, &style, &line.spans, detail_wrap);
                layout.set_align(hug(layout.is_rtl(), rtl));
                layout
            });
            laid.detail = Some(lines.collect());
        } else if detail_wrap.is_some() && laid.detail_room != detail_room {
            for line in laid.detail.iter_mut().flatten() {
                line.rewrap(detail_wrap);
            }
        }
        laid.title_room = title_room;
        laid.detail_room = detail_room;
        laid.fitted = width;
        let row = &laid.row;
        let mut text = laid.title.as_ref().map_or(line_height, |title| {
            let lines = match row.title_lines {
                0 => title.height(),
                most => title.height_of(most as usize),
            };
            (lift(baselines.0, title.baseline(), scale) as u32 + scale.logical(lines)).max(line_height)
        });
        for (line, shown) in detail_shown(row, laid.detail.as_deref().unwrap_or(&[])) {
            text += (lift(baselines.1, line.baseline(), scale) as u32 + scale.logical(line.height_of(shown))).max(small_line);
        }
        let least = if matches!(row.mark, Some(Mark::Icon(..))) { ICON } else { 0 };
        let height = (text.max(least) + PAD_Y * 2).max(self.row_least);
        let changed = height != laid.height;
        laid.height = height;
        changed
    }
    /// Fits what shows, from the top of the view until it's full. True if any heights changed.
    fn fit_shown(&mut self, cx: &mut Cx, view: &Range<u32>) -> bool {
        let mut changed = false;
        let first = self.rows.partition_point(|l| l.y + l.height <= view.start);
        let mut at = first;
        let mut y = self.rows.get(first).map_or(0, |l| l.y);
        while at < self.rows.len() && y < view.end {
            changed |= self.fit(cx, at);
            self.rows[at].y = y;
            y += self.rows[at].height;
            at += 1;
        }
        changed
    }

    /// Where the keyboard is.
    fn place(&self) -> Option<usize> {
        self.cursor.or(self.selected)
    }
    /// The keyboard arrives at a row: one that can be is selected, and what's there comes into view.
    fn land(&mut self, cx: &mut Cx, at: usize) {
        if self.place() == Some(at) {
            return;
        }
        let row = &self.rows[at].row;
        self.reveal = Some(row.key.clone());
        if row.selectable() {
            self.select_row(cx, at);
            self.keyed = true;
        } else {
            self.cursor = Some(at);
        }
        cx.relayout();
        cx.repaint();
    }
    fn select_row(&mut self, cx: &mut Cx, at: usize) {
        self.selected_key = Some(self.rows[at].row.key.clone());
        self.selected = Some(at);
        self.cursor = None;
        self.keyed = false;
        let id = cx.id();
        cx.emit(Event::RowChosen(id, at));
    }
    /// A press on a row, or what stands for one. `x` is where along the row.
    fn press(&mut self, cx: &mut Cx, at: usize, x: i32, clicks: u8) {
        let Some(row) = self.rows.get(at).map(|l| &l.row) else {
            return;
        };
        let id = cx.id();
        // The rows can change between the clicks. It's a double click only if they're on one row.
        let again = clicks == 2 && self.pressed.as_deref() == Some(row.key.as_str());
        self.pressed = Some(row.key.clone());
        match row.kind {
            RowKind::Heading | RowKind::Message => self.pressed = None,
            RowKind::Action => {
                self.cursor = Some(at);
                if !again {
                    cx.emit(Event::RowActivated(id, at));
                }
            }
            RowKind::Disclosure { chevron_only: false, .. } => {
                self.cursor = Some(at);
                cx.emit(Event::RowToggled(id, at));
            }
            RowKind::Disclosure { chevron_only: true, .. } if self.on_chevron(at, x) => {
                cx.emit(Event::RowToggled(id, at));
            }
            _ if again => cx.emit(Event::RowActivated(id, at)),
            _ => self.select_row(cx, at),
        }
        cx.repaint();
    }
    fn on_chevron(&self, at: usize, x: i32) -> bool {
        let start = self.rows[at].row.indent();
        let left = self.mirror(start, CHEVRON);
        x >= left && x < left + CHEVRON as i32
    }
    /// A logical left edge in terms of this list's direction, given a distance from the start edge.
    fn mirror(&self, from_start: u32, width: u32) -> i32 {
        if self.rtl {
            self.width as i32 - from_start as i32 - width as i32
        } else {
            from_start as i32
        }
    }
    /// A logical left edge, given a distance from the far edge.
    fn at_far_end(&self, distance: u32, width: u32) -> i32 {
        if self.rtl {
            distance as i32
        } else {
            self.width as i32 - distance as i32 - width as i32
        }
    }
    fn key(&mut self, cx: &mut Cx, key: Key) -> Handled {
        let id = cx.id();
        let count = self.rows.len();
        let stops = |at: &usize| self.rows[*at].row.stops();
        match key {
            Key::Up | Key::Down => {
                // Both stop at the ends. With nowhere to start from, they start at the top.
                let next = match self.place() {
                    Some(at) if key == Key::Down => (at + 1..count).find(stops),
                    Some(at) => (0..at).rfind(stops),
                    None => (0..count).find(stops),
                };
                if let Some(next) = next {
                    self.land(cx, next);
                }
                Handled::Yes
            }
            Key::Home | Key::End => {
                let next = if key == Key::Home { (0..count).find(stops) } else { (0..count).rfind(stops) };
                if let Some(next) = next {
                    self.land(cx, next);
                }
                Handled::Yes
            }
            Key::Left | Key::Right => {
                let Some(at) = self.place() else {
                    return Handled::No;
                };
                let RowKind::Disclosure { open, .. } = self.rows[at].row.kind else {
                    return Handled::No;
                };
                if open != ((key == Key::Right) != self.rtl) {
                    cx.emit(Event::RowToggled(id, at));
                }
                Handled::Yes
            }
            Key::Enter => {
                let Some(at) = self.place() else {
                    return Handled::No;
                };
                self.use_row(cx, at);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    /// Enter or Space on a row: it does what it does, without moving anything.
    fn use_row(&mut self, cx: &mut Cx, at: usize) {
        let id = cx.id();
        cx.emit(match self.rows[at].row.kind {
            RowKind::Disclosure { chevron_only: false, .. } => Event::RowToggled(id, at),
            _ => Event::RowActivated(id, at),
        });
    }
    fn text(&mut self, cx: &mut Cx, text: &str) -> Handled {
        let now = cx.shared.now;
        // A space between words is part of what's typed, and otherwise it uses the row.
        if text == " " && !self.type_ahead.as_ref().is_some_and(|typed| typed.searching(now)) {
            let usable = self.place().filter(|at| {
                matches!(self.rows[*at].row.kind, RowKind::Action | RowKind::Disclosure { chevron_only: false, .. })
            });
            return match usable {
                Some(at) => {
                    self.use_row(cx, at);
                    Handled::Yes
                }
                None => Handled::No,
            };
        }
        let place = self.place();
        let Some(typed) = &mut self.type_ahead else {
            return Handled::No;
        };
        let rows = &self.rows;
        let found = typed.find(cx.intl(), now, text, place, rows.len(), |at| {
            rows.get(at).filter(|l| l.row.stops()).map(|l| l.row.title.as_str())
        });
        match found {
            Some(at) => {
                self.land(cx, at);
                Handled::Yes
            }
            None => Handled::No,
        }
    }

    /// Draws a row and its parts.
    fn paint_row(&self, cx: &mut PaintCx, at: usize, laid: &Laid) {
        let (Some(title), Some(ellipsis), Some(small_ellipsis)) = (&laid.title, &self.ellipsis, &self.small_ellipsis) else {
            return;
        };
        let row = &laid.row;
        let width = cx.width();
        let scale = cx.scale();
        let y = laid.y as i32;
        let theme = *cx.theme();
        let lit = self.selected == Some(at);
        if lit {
            cx.fill(Rect::new(0, y, width, laid.height), theme.selection);
        }
        let over = |color: u32| if lit { theme.selection_ink } else { color };
        let top = y + PAD_Y as i32;
        let text_y = top + lift(self.baselines.0, title.baseline(), scale);
        let line = scale.logical(title.height_of(1)) as i32;
        let middle = text_y + line / 2;
        if let RowKind::Disclosure { open, .. } = row.kind {
            let at = self.mirror(row.indent(), CHEVRON);
            let inset = if self.rtl { CHEVRON as i32 - 11 } else { 2 };
            chevron(cx, at + inset, middle, open, self.rtl, over(theme.disabled_ink));
        }
        let chevron_room = row.chevron_width();
        match row.mark {
            Some(Mark::Dot(color)) => {
                let x = self.mirror(row.indent() + chevron_room, DOT);
                dot(cx, x, middle - DOT as i32 / 2, over(color));
            }
            Some(Mark::Icon(icon, color)) => {
                let x = self.mirror(row.indent() + chevron_room, ICON);
                let top = (middle - ICON as i32 / 2).max(y + PAD_Y as i32);
                let room = Rect::new(x - MARK_GAP as i32 / 2, top, ICON + MARK_GAP, ICON);
                draw_icon(cx, &icon, x, top, room, over(color), false);
            }
            Some(Mark::NoDot) | None => {}
        }
        // The far end: the badge last of all, then what's before it.
        let mut end = PAD_X;
        if let Some(badge) = &laid.badge {
            let wide = badge_width(badge, scale);
            let high = scale.logical(badge.height());
            let x = self.at_far_end(end, wide);
            let (fill, ink) = if lit { (theme.selection_ink, theme.selection) } else { (theme.accent, theme.ink) };
            pill(cx, Rect::new(x, middle - high as i32 / 2, wide, high), fill);
            let inset = (wide - scale.logical(badge.width())) as i32 / 2;
            cx.text(badge, x + inset, middle - high as i32 / 2, ink);
            end += wide + TAIL_GAP;
        }
        if let Some(trailing) = &laid.trailing {
            let wide = scale.logical(trailing.width());
            let x = self.at_far_end(end, wide);
            let baseline =
                text_y + scale.logical_toward_zero(title.baseline()) - scale.logical_toward_zero(trailing.baseline());
            cx.text(trailing, x, baseline, over(theme.disabled_ink));
        }
        let ink = match row.kind {
            RowKind::Heading => theme.shadow,
            RowKind::Message => theme.disabled_ink,
            RowKind::Action => theme.link,
            _ => cx.ink(),
        };
        let shown = match row.title_lines {
            0 => title.lines(),
            most => title.lines().min(most as usize),
        };
        let place = (row.lead(), laid.title_room);
        let mut line_y = if row.title_lines == 1 {
            self.paint_one_line(cx, title, ellipsis, place, text_y, over(ink), lit)
        } else {
            self.paint_text(cx, title, ellipsis, place, text_y, (shown, shown < title.lines()), over(ink), lit)
        };
        line_y = line_y.max(top + self.line as i32);
        let place = (row.lead(), laid.detail_room);
        let detail = laid.detail.as_deref().unwrap_or(&[]);
        for (layout, shown) in detail_shown(row, detail) {
            let top = line_y;
            let at = top + lift(self.baselines.1, layout.baseline(), scale);
            line_y = if row.detail_lines == 1 {
                self.paint_one_line(cx, layout, small_ellipsis, place, at, over(theme.disabled_ink), lit)
            } else {
                self.paint_text(cx, layout, small_ellipsis, place, at, (shown, shown < layout.lines()), over(theme.disabled_ink), lit)
            };
            line_y = line_y.max(top + self.small_line as i32);
        }
        if cx.focused() && self.cursor == Some(at) {
            cx.focus_ring(Rect::new(1, y, width.saturating_sub(2), laid.height));
        }
    }
    /// Draws the first line of text that doesn't wrap at the start side of its room, and says where the
    /// next line goes. What doesn't fit is cut with an ellipsis at the end its reading finishes.
    #[allow(clippy::too_many_arguments)]
    fn paint_one_line(
        &self,
        cx: &mut PaintCx,
        layout: &RichLayout,
        ellipsis: &TextLayout,
        place: (u32, u32),
        y: i32,
        color: u32,
        forced: bool,
    ) -> i32 {
        let (lead, room) = place;
        let scale = cx.scale();
        let (offset, advance) = layout.line_span(0);
        let wide = scale.logical(advance);
        let height = scale.logical(layout.height_of(1));
        let left = self.mirror(lead, room);
        let inset = scale.logical_toward_zero(offset);
        let draw = |cx: &mut PaintCx, x: i32, area: Rect| {
            if forced {
                // All of it takes the one color, as a selected row needs.
                let only = cx.text_bounds(x, area.y, area);
                cx.rich_text(layout, x, y, color, Some(1), Some(only));
            } else {
                cx.rich_text_within(layout, x, y, color, Some(1), area);
            }
        };
        if wide <= room && layout.lines() == 1 {
            let at = if self.rtl { left + (room - wide) as i32 } else { left };
            draw(cx, at - inset, Rect::new(at, y, wide, height));
            return y + height as i32;
        }
        let dots = scale.logical(ellipsis.width());
        let kept = room.saturating_sub(dots).min(wide);
        if layout.is_rtl() {
            // It reads from its right end, so that's the part to keep.
            let at = left + dots as i32;
            draw(cx, at + kept as i32 - wide as i32 - inset, Rect::new(at, y, kept, height));
            cx.text(ellipsis, left, y, color);
        } else {
            draw(cx, left - inset, Rect::new(left, y, kept, height));
            cx.text(ellipsis, left + kept as i32, y, color);
        }
        y + height as i32
    }
    /// Draws wrapped text at the start side of its room, with an ellipsis if there's more than shows,
    /// and says where the next line goes. `place` is its distance from the row's start and its room.
    /// `shown` is how many lines, and whether that leaves some out.
    #[allow(clippy::too_many_arguments)]
    fn paint_text(
        &self,
        cx: &mut PaintCx,
        layout: &RichLayout,
        ellipsis: &TextLayout,
        place: (u32, u32),
        y: i32,
        shown: (usize, bool),
        color: u32,
        forced: bool,
    ) -> i32 {
        let (lead, room) = place;
        let (lines, cut) = shown;
        let scale = cx.scale();
        let wide = scale.logical(ellipsis.width()) as i32;
        let para_rtl = layout.is_rtl();
        // Text that reads against the list still starts at the list's start, ellipsis and all.
        let shift = match (cut && para_rtl != self.rtl, self.rtl) {
            (false, _) => 0,
            (true, true) => -wide,
            (true, false) => wide,
        };
        let x = self.mirror(lead, room) + shift;
        let height = scale.logical(layout.height_of(lines));
        // With `only`, all of it takes the one color, as a selected row needs.
        let only = forced.then(|| cx.text_bounds(x, y, Rect::new(x, y, room, height)));
        cx.rich_text(layout, x, y, color, Some(lines), only);
        if cut {
            let (offset, advance) = layout.line_span(lines - 1);
            let line_left = x + scale.logical_toward_zero(offset);
            let at = if para_rtl { line_left - wide } else { line_left + scale.logical(advance) as i32 };
            let last_line = layout.height_of(lines) - layout.height_of(lines - 1);
            let line_y = y + (height - scale.logical(last_line)) as i32;
            cx.text(ellipsis, at, line_y, color);
        }
        y + height as i32
    }
}
impl Default for List {
    fn default() -> Self {
        Self::new()
    }
}

/// Text that reaches as far as the scripts of this language do, in fonts that are there. Every row holds it, so that a
/// row in the user's language is as tall as the next, and someone else's taller script grows only its own row.
fn strut_for(language: &str) -> &'static str {
    match language.split('-').next().unwrap_or(language) {
        "ar" | "fa" | "ur" => "Mgمن",
        "he" | "yi" => "Mgשל",
        "hi" | "mr" | "ne" => "Mgनक",
        "th" => "Mgไก",
        "ja" | "ko" | "zh" => "Mg日",
        _ => "Mg",
    }
}

/// How far text sits below the top of its line, to keep to the line's baseline, in logical pixels. A baseline higher
/// than the line's has nothing to do. Both are in physical pixels.
fn lift(line: i32, text: i32, scale: Scale) -> i32 {
    (scale.logical_floor(line) - scale.logical_floor(text)).max(0)
}

/// How text of one direction should sit in a list of another: at the start of the list, not its own.
fn hug(text_rtl: bool, list_rtl: bool) -> TextAlign {
    if text_rtl == list_rtl { TextAlign::Start } else { TextAlign::End }
}

/// Which lines of detail show, and how many lines of each.
fn detail_shown<'a>(row: &ListRow, lines: &'a [RichLayout]) -> impl Iterator<Item = (&'a RichLayout, usize)> {
    let mut left = match row.detail_lines {
        0 => usize::MAX,
        most => most as usize,
    };
    lines.iter().map_while(move |line| {
        let shown = line.lines().min(left);
        left -= shown;
        (shown != 0).then_some((line, shown))
    })
}

/// A pill grows with its digits, and is never narrower than it's tall.
fn badge_width(badge: &TextLayout, scale: Scale) -> u32 {
    (scale.logical(badge.width()) + BADGE_PAD * 2).max(scale.logical(badge.height()))
}

/// A waiting event about a row follows it, and goes if it went.
fn follow_events(cx: &mut Cx, moved: &[Option<usize>]) {
    let me = cx.id();
    cx.shared.events.retain_mut(|event| {
        let row = match event {
            Event::RowChosen(id, row) | Event::RowActivated(id, row) | Event::RowToggled(id, row) if *id == me => row,
            Event::ContextMenu { id, row: Some(row), .. } if *id == me => row,
            _ => return true,
        };
        match moved.get(*row).copied().flatten() {
            Some(now) => {
                *row = now;
                true
            }
            None => false,
        }
    });
}

fn dot(cx: &mut PaintCx, x: i32, y: i32, color: u32) {
    if !cx.scale().is_whole() {
        return cx.disc(Rect::new(x, y, DOT, DOT), color, 0, color, color);
    }
    for (row, inset) in [2, 1, 0, 0, 0, 0, 1, 2].into_iter().enumerate() {
        cx.fill(Rect::new(x + inset, y + row as i32, DOT - inset as u32 * 2, 1), color);
    }
}

/// A filled box with its corners cut.
fn pill(cx: &mut PaintCx, rect: Rect, color: u32) {
    let Rect { x, y, w, h } = rect;
    if h < 4 || w < 4 {
        cx.fill(rect, color);
        return;
    }
    cx.fill(Rect::new(x + 2, y, w - 4, 1), color);
    cx.fill(Rect::new(x + 1, y + 1, w - 2, 1), color);
    cx.fill(Rect::new(x, y + 2, w, h - 4), color);
    cx.fill(Rect::new(x + 1, y + h as i32 - 2, w - 2, 1), color);
    cx.fill(Rect::new(x + 2, y + h as i32 - 1, w - 4, 1), color);
}

impl Widget for List {
    fn rescale(&mut self, _cx: &mut Cx) {
        // `prepare` measures the lines again, and each row is shaped again as it shows.
        self.ellipsis = None;
        self.small_ellipsis = None;
        for laid in &mut self.rows {
            laid.title = None;
            laid.detail = None;
            laid.trailing = None;
            laid.badge = None;
            laid.fitted = 0;
        }
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.prepare(cx);
        let width = proposal.width.unwrap_or(self.width.max(160));
        Size { width, height: self.height.max(self.line) }
    }
    fn arrange(&mut self, _cx: &mut Cx, size: Size) {
        self.width = size.width;
    }
    fn laid_out(&mut self, cx: &mut Cx) {
        if !cx.shown() {
            self.view = 0..0;
            return;
        }
        self.prepare(cx);
        let size = cx.size();
        self.width = size.width;
        let whole = Rect::new(0, 0, size.width, size.height);
        let view = cx.view_rect().unwrap_or(whole);
        let top = view.y.max(0) as u32;
        let bottom = (view.y + view.h as i32).clamp(0, size.height as i32) as u32;
        self.view = top..bottom.max(top);
        let held = (top != 0).then(|| self.anchor_at(top)).flatten();
        let view = self.view.clone();
        if self.fit_shown(cx, &view) {
            self.stack();
            if let Some(held) = held {
                cx.hold_scroll(held);
            }
            cx.relayout();
            cx.repaint();
            // Only with heights settled, which the next round sees to.
            return;
        }
        let reveal = self.reveal.take();
        let at = reveal.as_ref().and_then(|key| self.rows.iter().position(|l| l.row.key == *key));
        if let Some(at) = at {
            let changed = self.fit(cx, at);
            if changed {
                self.stack();
                cx.relayout();
                cx.repaint();
            }
            let laid = &self.rows[at];
            // Rows that come into view can push it out again, so it's looked at until it stays.
            if changed || cx.scroll_to_show(Rect::new(0, laid.y as i32, size.width, laid.height)) {
                self.reveal = reveal;
            }
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let heights = cx.visible_heights();
        let top = heights.start.max(0) as u32;
        let first = self.rows.partition_point(|l| l.y + l.height <= top);
        for (offset, laid) in self.rows[first..].iter().enumerate() {
            if laid.y as i32 >= heights.end {
                break;
            }
            self.paint_row(cx, first + offset, laid);
        }
        if cx.focused() {
            let width = cx.width();
            cx.focus_ring(Rect::new(1, 1, width.saturating_sub(2), cx.height().saturating_sub(2)));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { x, y, clicks } => {
                if let Some(at) = self.at(y) {
                    self.press(cx, at, x, clicks);
                }
                Handled::Yes
            }
            InputEvent::SecondaryPress { x, y } => {
                let id = cx.id();
                let row = self.at(y).filter(|at| self.rows[*at].row.stops());
                cx.emit(Event::ContextMenu { id, row, x, y });
                Handled::Yes
            }
            InputEvent::Key { key, mods } if !mods.shortcut() && !mods.has(Mods::ALT) => self.key(cx, key),
            InputEvent::Text(text) => self.text(cx, text),
            InputEvent::FocusIn | InputEvent::FocusOut => {
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn tooltip_at(&self, _x: i32, y: i32) -> Option<(&str, Rect)> {
        let laid = &self.rows[self.at(y)?];
        (!laid.row.tooltip.is_empty()).then(|| (laid.row.tooltip.as_str(), Rect::new(0, laid.y as i32, self.width, laid.height)))
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        let id = cx.id();
        match *action {
            // As a press away from any chevron is.
            Action::Choose(row) => self.press(cx, row, i32::MIN, 1),
            Action::ActivateRow(row) if self.rows.get(row).is_some_and(|l| l.row.stops()) => {
                cx.emit(Event::RowActivated(id, row));
            }
            Action::ToggleRow(row) if self.rows.get(row).is_some_and(|l| matches!(l.row.kind, RowKind::Disclosure { .. })) => {
                cx.emit(Event::RowToggled(id, row));
            }
            _ => {}
        }
    }
    fn anchor_at(&self, y: u32) -> Option<Anchor> {
        let at = self.at(y as i32)?;
        let laid = &self.rows[at];
        Some(Anchor { section: laid.id, block: 0, byte: laid.y + laid.height - y })
    }
    fn anchor_y(&self, anchor: &Anchor) -> Option<u32> {
        let laid = self.rows.iter().find(|l| l.id == anchor.section)?;
        Some((laid.y + laid.height).saturating_sub(anchor.byte))
    }
    fn semantics(&self) -> Semantics {
        let items = self.rows.iter().enumerate().map(|(at, laid)| {
            let row = &laid.row;
            Item {
                role: row.role(),
                name: row.title.clone(),
                value: row.key.clone(),
                state: State {
                    selected: self.selected == Some(at),
                    expanded: matches!(row.kind, RowKind::Disclosure { open: true, .. }),
                    ..State::default()
                },
                enabled: row.stops(),
                rect: Rect::new(0, laid.y as i32, self.width, laid.height),
            }
        });
        Semantics {
            role: self.role,
            name: self.name.clone(),
            value: self.selected.and_then(|at| self.row(at)).map_or(String::new(), |row| row.title.clone()),
            items: items.collect(),
            ..Semantics::default()
        }
    }
}
