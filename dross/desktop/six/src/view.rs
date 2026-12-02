//! The code view: a control that shows the lines of a window of the editor. Only the lines on screen are ever laid out, line
//! height is fixed, and a line that's all ASCII paints from a table of masks with no shaping at all. Any other line is shaped and
//! kept while it shows. Text in here is always left to right per line, so that `// مرحبا x` keeps its `//` on the left, with
//! the Arabic right inside it. See "Code views" in TOOLKIT.md for how else this differs from the text rules.
use crate::{
    buffer::{Buffer, LineChange, Pos},
    chars::{cells, col_at_vcol, is_bidi_format, next_grapheme, vcol_of},
    lex::Kind,
    vim::{Mode, Pattern, Vim, VisualKind},
};
use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
use oscar_text::{Bounds, Caret, Direction, Family, RichLayout, Span, Style, TextLayout, TextSystem};
use oscar_ui::{
    ContentType, Cursor, Cx, Event, Handled, InputEvent, Key as UiKey, Mods, PaintCx, Preedit, Proposal, Rect, Role, Scale, Semantics, Size, TextInput,
    Widget,
};
use ropey::Rope;

/// Logical text size.
pub const FONT_SIZE: u32 = 13;
/// Lines longer than this aren't laid out whole: a window of them around the cursor shows.
const LONG_LINE: usize = 16 << 10;
/// Most search matches drawn on a line.
const MOST_MATCHES: usize = 256;

const COMMENT: u32 = 0x5f6a72;
const DOC: u32 = 0x3f6080;
const STRING: u32 = 0x1d7031;
const NUMBER: u32 = 0x0a52b0;
const KEYWORD: u32 = 0x9a1a52;
const TYPE: u32 = 0x5f36ad;
const MACRO: u32 = 0x9a4d00;
const ATTRIBUTE: u32 = 0x6f5300;
const SPECIAL: u32 = 0xa02020;
const MATCH: u32 = 0xf7e9b0;
const GUTTER: u32 = 0xdcdcd6;
const MARK_ERROR: u32 = 0xc03030;
const MARK_OTHER: u32 = 0xc09030;

const PLAIN_INK: u8 = 0;
const SPECIAL_INK: u8 = 9;

fn ink_of(kind: Kind) -> u8 {
    match kind {
        Kind::Comment => 1,
        Kind::Doc => 2,
        Kind::Str => 3,
        Kind::Number => 4,
        Kind::Keyword => 5,
        Kind::Type => 6,
        Kind::Macro => 7,
        Kind::Lifetime | Kind::Attribute => 8,
    }
}

fn color_of(ink: u8, plain: u32) -> u32 {
    match ink {
        1 => COMMENT,
        2 => DOC,
        3 => STRING,
        4 => NUMBER,
        5 => KEYWORD,
        6 => TYPE,
        7 => MACRO,
        8 => ATTRIBUTE,
        9 => SPECIAL,
        _ => plain,
    }
}

/// One glyph's coverage at one of four places within a pixel.
struct CellMask {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    coverage: Box<[u8]>,
}

/// ASCII's glyphs in the fixed-width face, made as they're first needed, and where one cell falls.
pub struct AsciiPainter {
    masks: Vec<[Option<CellMask>; 4]>,
    layouts: Vec<Option<TextLayout>>,
    /// The width of a cell in 1/1024 of a pixel. It's a fraction, and shaped lines keep to it.
    advance: u32,
    /// In physical pixels.
    pub line_height: i32,
    pub baseline: i32,
    /// How far text sits below a row's top.
    pub raise: i32,
    measured_for: Option<Scale>,
}

impl AsciiPainter {
    pub fn new() -> Self {
        Self {
            masks: (0..128).map(|_| [const { None }; 4]).collect(),
            layouts: (0..128).map(|_| None).collect(),
            advance: 8 << 10,
            line_height: 18,
            baseline: 14,
            raise: 0,
            measured_for: None,
        }
    }

    pub fn style(scale: Scale) -> Style<'static> {
        Style { size: scale.text_size(FONT_SIZE), family: Family::Mono, direction: Direction::Ltr, ..Style::default() }
    }

    /// Measures the face at this scale, once.
    pub fn measure(&mut self, text: &mut TextSystem, scale: Scale) {
        if self.measured_for == Some(scale) {
            return;
        }
        self.measured_for = Some(scale);
        let style = Self::style(scale);
        let long = "M".repeat(1000);
        let width = text.layout(&long, &style, None).width();
        self.advance = (width as u64 * 1024 / 1000) as u32;
        let one = text.layout("M", &style, None);
        // Room for what's a little taller, such as Han, which comes out a pixel more at this size.
        self.line_height = one.height() as i32 + scale.physical(1) as i32;
        self.baseline = one.baseline();
        self.raise = 0;
        for slot in &mut self.masks {
            *slot = [const { None }; 4];
        }
        for layout in &mut self.layouts {
            *layout = None;
        }
    }

    /// Where a cell's left edge is, in quarters of a physical pixel.
    fn quarters(&self, cell: usize) -> u64 {
        (cell as u64 * self.advance as u64 + 128) >> 8
    }

    /// The left edge of a cell, in physical pixels.
    pub fn cell_x(&self, cell: usize) -> i32 {
        (self.quarters(cell) >> 2) as i32
    }

    /// How wide some cells are, rounding up.
    pub fn cells_width(&self, cells: usize) -> u32 {
        ((cells as u64 * self.advance as u64).div_ceil(1024)) as u32
    }

    /// The cell at this physical distance, with the fraction of it past that point out of 1024.
    fn cell_at(&self, x: i32) -> (usize, u32) {
        let x = x.max(0) as u64 * 1024;
        ((x / self.advance as u64) as usize, ((x % self.advance as u64) * 1024 / self.advance as u64) as u32)
    }

    /// Makes sure each of these has its mask for where a digit of a line number falls.
    fn prepare_digits(&mut self, text: &mut TextSystem, scale: Scale, cell: usize) {
        let quarter = (self.quarters(cell) & 3) as usize;
        for b in b'0'..=b'9' {
            if self.masks[b as usize][quarter].is_none() {
                self.make(text, scale, b, quarter);
            }
        }
    }

    /// Makes sure every byte of this text has its mask for where it falls, starting at this cell.
    fn prepare(&mut self, text: &mut TextSystem, scale: Scale, bytes: &[u8], first_cell: usize) {
        for (at, &b) in bytes.iter().enumerate() {
            if !(0x21..0x7f).contains(&b) {
                continue;
            }
            let quarter = (self.quarters(first_cell + at) & 3) as usize;
            if self.masks[b as usize][quarter].is_none() {
                self.make(text, scale, b, quarter);
            }
        }
    }

    fn make(&mut self, text: &mut TextSystem, scale: Scale, byte: u8, quarter: usize) {
        if self.layouts[byte as usize].is_none() {
            let one = [byte];
            let glyph = core::str::from_utf8(&one).unwrap_or("?");
            self.layouts[byte as usize] = Some(text.layout(glyph, &Self::style(scale), None));
        }
        let Some(layout) = &self.layouts[byte as usize] else {
            return;
        };
        let mut made = None;
        text.paint_quarters(layout, quarter as i32, 0, |mask| {
            made = Some(CellMask { left: mask.x, top: mask.y, width: mask.width, height: mask.height, coverage: mask.coverage.into() });
        });
        self.masks[byte as usize][quarter] = made;
    }

    /// Draws one byte at this cell, the row's corner at `origin`, in physical pixels from the control's corner.
    fn draw(&self, cx: &mut PaintCx, byte: u8, cell: usize, origin: (i32, i32), color: u32) {
        let quarters = self.quarters(cell);
        let (x, quarter) = ((quarters >> 2) as i32, (quarters & 3) as usize);
        if let Some(Some(mask)) = self.masks.get(byte as usize).map(|m| m[quarter].as_ref()) {
            cx.mask(origin.0 + x + mask.left, origin.1 + mask.top, mask.width, mask.height, &mask.coverage, color);
        }
    }
}

impl Default for AsciiPainter {
    fn default() -> Self {
        Self::new()
    }
}

/// A line as it shows: what's drawn for it, how that relates to the buffer's bytes, and its colors.
#[derive(Default)]
struct Row {
    line: usize,
    /// The display copy: tabs as spaces, and what's hidden as placeholders. A long line's window of it.
    text: String,
    /// Each display byte's ink.
    inks: Vec<u8>,
    /// Places where display bytes stop following buffer bytes one for one: display byte, then buffer byte. Empty if they all do.
    map: Vec<(u32, u32)>,
    /// Shaped, if it isn't all ASCII.
    layout: Option<RichLayout>,
    /// Buffer byte and cell that the display copy starts from, for a long line.
    from_col: usize,
    from_cell: usize,
    /// The search matches shown, in display bytes.
    matches: Vec<(u32, u32)>,
    /// What's selected, as a range of display bytes.
    selected: Option<(u32, u32)>,
    /// What's being composed, in display bytes.
    composing: Option<(u32, u32)>,
    /// What's selected, where it's shaped.
    selected_rects: Vec<Bounds>,
    /// The gutter marks this line, with how bad it is.
    mark: Option<u8>,
    /// Needs making again.
    stale: bool,
}

impl Row {
    fn display_of(&self, col: usize) -> usize {
        let col = col.saturating_sub(self.from_col);
        if self.map.is_empty() {
            return col.min(self.text.len());
        }
        // The last anchor at or before this buffer byte.
        let at = self.map.partition_point(|(_, buffer)| *buffer as usize <= col);
        match at.checked_sub(1).map(|at| self.map[at]) {
            Some((display, buffer)) => {
                (display as usize + col - buffer as usize).min(self.text.len())
            }
            None => col.min(self.text.len()),
        }
    }

    fn buffer_of(&self, display: usize) -> usize {
        let col = if self.map.is_empty() {
            display
        } else {
            let at = self.map.partition_point(|(d, _)| *d as usize <= display);
            match at.checked_sub(1).map(|at| self.map[at]) {
                Some((d, buffer)) => {
                    // Inside a placeholder or a tab, it's the character itself.
                    let next = self.map.get(at).map_or(usize::MAX, |(_, b)| *b as usize);
                    (buffer as usize + display - d as usize).min(next.saturating_sub(1).max(buffer as usize))
                }
                None => display,
            }
        };
        col + self.from_col
    }
}

/// How a hidden character shows: as Vim shows it.
fn placeholder(c: char) -> String {
    let code = c as u32;
    match code {
        0..=0x1f => format!("^{}", char::from_u32(code + 0x40).unwrap_or('?')),
        0x7f => String::from("^?"),
        0x80..=0x9f => format!("<{code:02x}>"),
        _ => format!("<{code:04x}>"),
    }
}

/// Pairs of offsets.
type Spans = Vec<(u32, u32)>;

/// Makes the display copy of a line. Returns the text, the map and which display bytes are placeholders.
fn display_line(line: &str, tabstop: usize, from_cell: usize) -> (String, Spans, Spans) {
    if line.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return (String::from(line), Vec::new(), Vec::new());
    }
    let mut text = String::with_capacity(line.len() + 8);
    let mut map = Vec::new();
    let mut special = Vec::new();
    let mut vcol = from_cell;
    for (at, c) in line.char_indices() {
        if c == '\t' {
            let width = tabstop - vcol % tabstop;
            map.push((text.len() as u32, at as u32));
            for _ in 0..width {
                text.push(' ');
            }
            vcol += width;
            map.push((text.len() as u32, at as u32 + 1));
        } else if c.is_control() || is_bidi_format(c) {
            map.push((text.len() as u32, at as u32));
            let shown = placeholder(c);
            let start = text.len() as u32;
            text.push_str(&shown);
            special.push((start, text.len() as u32));
            vcol += cells(c);
            map.push((text.len() as u32, (at + c.len_utf8()) as u32));
        } else {
            text.push(c);
            vcol += cells(c);
        }
    }
    (text, map, special)
}

fn span_of(ink: u8, range: core::ops::Range<usize>) -> Span {
    Span { range, color: Some(color_of(ink, 0)), ..Span::default() }
}

/// Where a long line's window starts, for a cursor at `col`.
fn long_window(buffer: &Buffer, line: usize, col: usize) -> usize {
    if buffer.line_len(line) <= LONG_LINE {
        return 0;
    }
    let step = LONG_LINE / 4;
    (col.saturating_sub(LONG_LINE / 2)) / step * step
}

/// Everything about how lines are drawn that doesn't change with the line.
struct RowContext<'a> {
    tabstop: usize,
    scale: Scale,
    pattern: Option<&'a Pattern>,
}

fn make_row(text_system: &mut TextSystem, painter: &mut AsciiPainter, buffer: &mut Buffer, line: usize, from_col: usize, context: &RowContext) -> Row {
    let whole = buffer.line(line);
    let tabstop = context.tabstop;
    let long = whole.len() > LONG_LINE;
    let (slice_start, slice_end) = if long {
        let mut start = from_col.min(whole.len());
        while !whole.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + LONG_LINE).min(whole.len());
        while !whole.is_char_boundary(end) {
            end -= 1;
        }
        (start, end)
    } else {
        (0, whole.len())
    };
    let from_cell = if slice_start > 0 { vcol_of(&whole, slice_start, tabstop) } else { 0 };
    let (text, map, special) = display_line(&whole[slice_start..slice_end], tabstop, from_cell);
    drop(whole);
    let mut row = Row { line, text, map, from_col: slice_start, from_cell, ..Row::default() };
    row.inks = vec![PLAIN_INK; row.text.len()];
    if !long {
        // Bytes the lexer names, by what they show as.
        let mut tokens: Vec<(core::ops::Range<usize>, Kind)> = Vec::new();
        buffer.tokens(line, &mut |range, kind| tokens.push((range, kind)));
        for (range, kind) in tokens {
            let (start, end) = (row.display_of(range.start), row.display_of(range.end));
            if let Some(part) = row.inks.get_mut(start..end) {
                part.fill(ink_of(kind));
            }
        }
    }
    for (start, end) in &special {
        row.inks[*start as usize..*end as usize].fill(SPECIAL_INK);
    }
    if row.text.is_ascii() {
        painter.prepare(text_system, context.scale, row.text.as_bytes(), from_cell);
    } else {
        row.layout = Some(shape(text_system, &row.text, &row.inks, None, context.scale));
    }
    mark_matches(&mut row, context.pattern, buffer);
    row
}

fn shape(text_system: &mut TextSystem, text: &str, inks: &[u8], composing: Option<(u32, u32)>, scale: Scale) -> RichLayout {
    let mut spans = Vec::new();
    let mut at = 0;
    while at < inks.len() {
        let ink = inks[at];
        let mut end = at + 1;
        while end < inks.len() && inks[end] == ink {
            end += 1;
        }
        if ink != PLAIN_INK {
            spans.push(span_of(ink, at..end));
        }
        at = end;
    }
    if let Some((start, end)) = composing {
        spans.push(Span { range: start as usize..end as usize, underline: true, ..Span::default() });
    }
    text_system.layout_rich(text, &AsciiPainter::style(scale), &spans, None)
}

fn mark_matches(row: &mut Row, pattern: Option<&Pattern>, buffer: &Buffer) {
    row.matches.clear();
    let Some(pattern) = pattern else { return };
    let text = buffer.line(row.line);
    if text.len() > LONG_LINE {
        return;
    }
    for found in pattern.all_in_line(&text, MOST_MATCHES) {
        let (start, end) = (row.display_of(found.start), row.display_of(found.end));
        if end > start {
            row.matches.push((start as u32, end as u32));
        }
    }
}

// A change's effect on the rows there are: what it replaced is stale, and what's after it moves.
fn apply_change(rows: &mut [Row], change: &LineChange) {
    let last_replaced = change.first.saturating_add(change.removed.max(1));
    for row in rows.iter_mut() {
        if row.line >= change.first && row.line < last_replaced {
            row.stale = true;
        }
        if row.line >= change.first + change.removed {
            row.line = row.line + change.added - change.removed;
        }
        let recolored_to = change.first.saturating_add(change.added).saturating_add(change.recolored);
        if row.line >= change.first && row.line < recolored_to {
            row.stale = true;
        }
    }
}

/// What the program should do about a key or the pointer, from `take_input`.
#[derive(Clone, Debug)]
pub enum ViewInput {
    Key(UiKey, Mods),
    Text(String),
    Press(Pos, u8),
    Drag(Pos),
    Wheel(i32),
    Paste(String),
    Focus,
}

/// Where the cursor shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaretPlace {
    row: usize,
    /// In physical pixels from the text's corner, along the line.
    x: i32,
    width: u32,
    /// Display bytes it covers.
    from: usize,
    to: usize,
    bar: bool,
}

pub struct CodeEditor {
    pub window: usize,
    painter: AsciiPainter,
    rows: Vec<Row>,
    /// How many rows fit, once laid out.
    fit: usize,
    /// Physical pixels from the corner to where text begins.
    gutter: i32,
    scale: Scale,
    gutter_cells: usize,
    /// How far along the lines the view is, in physical pixels.
    left: i32,
    top: usize,
    caret: Option<CaretPlace>,
    /// Current window of the program, and the mode it's in.
    current: bool,
    insert: bool,
    command_keys: bool,
    relative: bool,
    number: bool,
    cursor_line: usize,
    rope: Rope,
    input: Vec<ViewInput>,
    preedit: Option<Preedit>,
    preedit_changed: bool,
    highlight: Option<(String, Pattern)>,
    resized: bool,
    pointer_down: bool,
    name: String,
    stale: bool,
    drag_at: Pos,
    width: u32,
    composing_row: Option<usize>,
}

impl CodeEditor {
    pub fn new(window: usize, name: String) -> Self {
        Self {
            window,
            painter: AsciiPainter::new(),
            rows: Vec::new(),
            fit: 0,
            gutter: 0,
            scale: Scale::ONE,
            gutter_cells: 0,
            left: 0,
            top: 0,
            caret: None,
            current: true,
            insert: false,
            command_keys: true,
            relative: false,
            number: false,
            cursor_line: 0,
            rope: Rope::new(),
            input: Vec::new(),
            preedit: None,
            preedit_changed: false,
            highlight: None,
            resized: false,
            pointer_down: false,
            name,
            stale: true,
            drag_at: Pos::default(),
            width: 0,
            composing_row: None,
        }
    }

    pub fn take_input(&mut self) -> Vec<ViewInput> {
        core::mem::take(&mut self.input)
    }

    /// How many lines fit, if that's changed since this was last asked.
    pub fn take_resized(&mut self) -> Option<usize> {
        core::mem::take(&mut self.resized).then_some(self.fit)
    }

    /// How many cells fit across, past the gutter.
    pub fn cols(&self) -> usize {
        let across = (self.scale.physical_signed(self.width as i32) - self.gutter).max(0) as u64;
        (across * 1024 / self.painter.advance.max(1) as u64) as usize
    }

    /// What's being composed goes in as typed.
    pub fn is_composing(&self) -> bool {
        self.preedit.is_some()
    }

    /// The first line shown, and how far along the lines the view is.
    pub fn scrolled(&self) -> (usize, i32) {
        (self.top, self.left)
    }

    /// Whether a line on the screen is being drawn from a shaped layout, for tests.
    pub fn is_shaped(&self, line: usize) -> Option<bool> {
        self.rows.iter().find(|row| row.line == line).map(|row| row.layout.is_some())
    }

    /// The text shown for a line, for tests.
    pub fn shown_text(&self, line: usize) -> Option<&str> {
        self.rows.iter().find(|row| row.line == line).map(|row| row.text.as_str())
    }

    fn row_top(&self, row: usize, scale: Scale) -> i32 {
        scale.logical_toward_zero(row as i32 * self.painter.line_height)
    }

    fn row_height_logical(&self, scale: Scale) -> u32 {
        scale.logical(self.painter.line_height as u32)
    }

    fn repaint_row(&self, cx: &mut Cx, row: usize) {
        let scale = cx.scale();
        let width = cx.size().width;
        cx.repaint_rect(Rect::new(0, self.row_top(row, scale), width, self.row_height_logical(scale)));
    }

    /// Repaints part of a row's text, in physical pixels from the text's corner, with a pixel to spare for what overhangs.
    fn repaint_span(&self, cx: &mut Cx, row: usize, x: i32, width: u32) {
        let scale = cx.scale();
        let height = self.row_height_logical(scale);
        let left = (self.gutter + x - self.left - 1).max(self.gutter);
        let right = self.gutter + x - self.left + width as i32 + 1;
        if right <= left {
            return;
        }
        let logical_left = scale.logical_floor(left);
        let logical_right = scale.logical_ceil(right);
        cx.repaint_rect(Rect::new(logical_left, self.row_top(row, scale), (logical_right - logical_left) as u32, height));
    }

    fn repaint_gutter(&self, cx: &mut Cx, row: usize) {
        let scale = cx.scale();
        let width = scale.logical(self.gutter as u32);
        cx.repaint_rect(Rect::new(0, self.row_top(row, scale), width, self.row_height_logical(scale)));
    }

    fn repaint_caret(&self, cx: &mut Cx, caret: CaretPlace) {
        self.repaint_span(cx, caret.row, caret.x, caret.width.max(2));
    }

    /// Brings what's shown up to date with the editor, asking for only what changed to be drawn.
    pub fn sync(&mut self, cx: &mut Cx, vim: &mut Vim) {
        let scale = cx.scale();
        self.painter.measure(cx.text_system(), scale);
        let current = vim.window_id() == self.window;
        let mode = vim.mode;
        let Some(window) = vim.window_at_mut(self.window) else {
            return;
        };
        let changes = window.take_changes();
        let (top, cursor, buffer_id) = (window.top, window.cursor, window.buffer);
        if self.fit == 0 {
            self.stale = true;
            return;
        }
        let (number, relative, tabstop) = (vim.options.number, vim.options.relativenumber, vim.options.tabstop);
        let selection = if current { vim.selection() } else { None };
        // A new pattern changes what's marked on every row.
        let wanted = vim.options.hlsearch && vim.search.highlight && !vim.search.text.is_empty();
        let same = wanted && self.highlight.as_ref().is_some_and(|(text, _)| *text == vim.search.text);
        let mut whole = core::mem::take(&mut self.stale);
        if !same && (wanted || self.highlight.is_some()) {
            self.highlight = if wanted { vim.highlight_pattern().map(|pattern| (vim.search.text.clone(), pattern)) } else { None };
            whole = true;
            for row in &mut self.rows {
                row.stale = true;
            }
        }
        let Some(buffer) = vim.buffer_at_mut(buffer_id) else {
            return;
        };
        let line_count = buffer.line_count();
        // How much room numbers want.
        let number_cells = if number || relative {
            let mut digits = 1;
            let mut rest = line_count;
            while rest >= 10 {
                digits += 1;
                rest /= 10;
            }
            digits.max(3) + 1
        } else {
            0
        };
        let new_gutter = if number_cells > 0 { self.painter.cells_width(number_cells) as i32 } else { scale.physical_signed(4) };
        // Whole logical pixels, so that the text starts where a logical position lands.
        let new_gutter = scale.physical_signed(scale.logical_ceil(new_gutter));
        if number_cells != self.gutter_cells || new_gutter != self.gutter || number != self.number || relative != self.relative {
            for cell in 0..number_cells {
                self.painter.prepare_digits(cx.text_system(), scale, cell);
            }
            self.gutter_cells = number_cells;
            self.gutter = new_gutter;
            self.number = number;
            self.relative = relative;
            whole = true;
        }
        // Lines coming or going move everything below them, if that shows.
        let last_shown = top + self.fit;
        for change in &changes {
            if change.removed == usize::MAX {
                self.rows.clear();
                whole = true;
                break;
            }
            if change.added != change.removed && change.first < last_shown {
                whole = true;
            }
            apply_change(&mut self.rows, change);
        }
        if top != self.top {
            whole = true;
            self.top = top;
        }
        let was_composing = self.composing_row.take();
        let composing_now = current && matches!(mode, Mode::Insert | Mode::Replace) && self.preedit.is_some();
        let preedit_changed = core::mem::take(&mut self.preedit_changed);
        // The rows, kept where they're still right.
        let context = RowContext { tabstop, scale, pattern: self.highlight.as_ref().map(|(_, pattern)| pattern) };
        let mut old = core::mem::take(&mut self.rows).into_iter().peekable();
        let mut rows = Vec::with_capacity(self.fit);
        let mut changed_spans: Vec<(usize, i32, u32)> = Vec::new();
        for at in 0..self.fit {
            let line = top + at;
            if line >= line_count {
                break;
            }
            let mut kept = None;
            while let Some(row) = old.peek() {
                if row.line < line {
                    old.next();
                } else {
                    if row.line == line {
                        kept = old.next();
                    }
                    break;
                }
            }
            let from = if line == cursor.line { long_window(buffer, line, cursor.col) } else { kept.as_ref().map_or(0, |row| row.from_col) };
            let redo_composition = (preedit_changed || was_composing == Some(at)) && line == cursor.line;
            let row = match kept {
                Some(row) if !row.stale && row.from_col == from && !redo_composition => row,
                previous => {
                    let mut new = make_row(cx.text_system(), &mut self.painter, buffer, line, from, &context);
                    if composing_now && line == cursor.line {
                        splice_composition(cx.text_system(), &mut new, cursor.col, self.preedit.as_ref(), scale);
                        self.composing_row = Some(at);
                    }
                    if !whole {
                        match &previous {
                            Some(previous) if previous.layout.is_none() && new.layout.is_none() && previous.from_cell == new.from_cell => {
                                if let Some((first, end)) = differing_cells(previous, &new) {
                                    let x = self.painter.cell_x(new.from_cell + first);
                                    let right = self.painter.cell_x(new.from_cell + end);
                                    changed_spans.push((at, x, (right - x) as u32));
                                }
                            }
                            _ => changed_spans.push((at, 0, u32::MAX)),
                        }
                    }
                    new
                }
            };
            rows.push(row);
        }
        drop(old);
        self.rows = rows;
        if let Some(buffer) = vim.buffer_at_mut(buffer_id)
            && core::mem::take(&mut buffer.marks_changed)
        {
            whole = true;
        }
        let buffer_ref = vim.buffer_at(buffer_id);
        if let Some(buffer) = buffer_ref {
            for row in self.rows.iter_mut() {
                let found = buffer.marked_lines.binary_search_by_key(&row.line, |(line, _)| *line);
                row.mark = found.ok().map(|at| buffer.marked_lines[at].1);
            }
        }
        // What's selected.
        let mut newly_selected: Vec<usize> = Vec::new();
        if let Some(buffer) = buffer_ref {
            for (at, row) in self.rows.iter_mut().enumerate() {
                let before = row.selected;
                select_row(row, selection, tabstop, buffer);
                if row.selected != before {
                    newly_selected.push(at);
                }
            }
        }
        // Numbers.
        let cursor_moved = cursor.line != self.cursor_line;
        self.cursor_line = cursor.line;
        // The cursor.
        let old_caret = self.caret;
        self.caret = self.place_caret(cursor, top, mode, vim.buffer_at(buffer_id));
        self.current = current;
        self.insert = matches!(mode, Mode::Insert | Mode::Replace);
        self.command_keys = matches!(mode, Mode::Normal | Mode::Visual(_));
        // Keeping the cursor in view along the line.
        if self.keep_caret_in_view(cx) {
            whole = true;
        }
        if whole {
            cx.repaint();
        } else {
            for (row, x, width) in changed_spans {
                if width == u32::MAX {
                    self.repaint_row(cx, row);
                } else {
                    self.repaint_span(cx, row, x, width);
                }
            }
            for row in newly_selected {
                self.repaint_row(cx, row);
            }
            if relative && cursor_moved {
                for row in 0..self.rows.len() {
                    self.repaint_gutter(cx, row);
                }
            }
            if old_caret != self.caret {
                if let Some(caret) = old_caret {
                    self.repaint_caret(cx, caret);
                }
                if let Some(caret) = self.caret {
                    self.repaint_caret(cx, caret);
                }
            }
        }
        if let Some(buffer) = vim.buffer_at(buffer_id) {
            self.rope = buffer.rope().clone();
        }
    }

    /// Where the cursor shows, if its line is on screen.
    fn place_caret(&self, cursor: Pos, top: usize, mode: Mode, buffer: Option<&Buffer>) -> Option<CaretPlace> {
        let row_index = cursor.line.checked_sub(top)?;
        let row = self.rows.get(row_index)?;
        let bar = matches!(mode, Mode::Insert);
        if row.layout.is_none() {
            let from = row.display_of(cursor.col);
            let (from, to) = if bar {
                (from, from + 1)
            } else {
                let line = buffer.map(|b| b.line(cursor.line));
                let next = line.as_ref().map_or(cursor.col + 1, |line| next_grapheme(line, cursor.col));
                let to = row.display_of(next).max(from + 1);
                // On a tab, the cursor is on its last cell, as in Vim.
                let on_tab = line.as_ref().is_some_and(|line| line.as_bytes().get(cursor.col) == Some(&b'\t'));
                if on_tab { (to - 1, to) } else { (from, to) }
            };
            let x = self.painter.cell_x(row.from_cell + from);
            let width = (self.painter.cell_x(row.from_cell + to) - x) as u32;
            return Some(CaretPlace { row: row_index, x, width: if bar { 2 } else { width.max(1) }, from, to, bar });
        }
        let layout = row.layout.as_ref()?;
        let from = row.display_of(cursor.col);
        let composing_end = row.composing.map(|(_, end)| end as usize);
        if bar || from >= row.text.len() || composing_end.is_some() {
            let at = composing_end.unwrap_or(from);
            let bounds = layout.caret_bounds(Caret::at(at));
            return Some(CaretPlace { row: row_index, x: bounds.x, width: if bar { 2 } else { self.painter.cells_width(1) }, from: at, to: at, bar });
        }
        let line = buffer.map(|b| b.line(cursor.line));
        let next = line.as_ref().map_or(cursor.col + 1, |line| next_grapheme(line, cursor.col));
        let to = row.display_of(next).max(from + 1);
        let bounds = layout.rects(from..to);
        match bounds.first() {
            Some(first) => Some(CaretPlace { row: row_index, x: first.x, width: first.width.max(1), from, to, bar }),
            None => {
                let bounds = layout.caret_bounds(Caret::at(from));
                Some(CaretPlace { row: row_index, x: bounds.x, width: self.painter.cells_width(1), from, to, bar })
            }
        }
    }

    /// Slides the view along the lines by half a screen when the cursor leaves it. True if it moved.
    fn keep_caret_in_view(&mut self, cx: &Cx) -> bool {
        let Some(caret) = self.caret else {
            return false;
        };
        let scale = cx.scale();
        let room = scale.physical_signed(self.width as i32) - self.gutter;
        if room <= 0 {
            return false;
        }
        let right = caret.x + caret.width as i32;
        if caret.x >= self.left && right <= self.left + room {
            return false;
        }
        let wanted = if right <= room {
            0
        } else {
            let middle = (caret.x - room / 2).max(0);
            scale.physical_signed(scale.logical_toward_zero(middle))
        };
        if wanted == self.left {
            return false;
        }
        self.left = wanted;
        true
    }

    /// The buffer place at this point in the control.
    fn place_at(&self, x: i32, y: i32, cx: &Cx) -> Option<Pos> {
        let scale = cx.scale();
        let row_index = (scale.physical_signed(y) / self.painter.line_height.max(1)).max(0) as usize;
        let row = self.rows.get(row_index).or(self.rows.last())?;
        let along = scale.physical_signed(x) - self.gutter + self.left;
        let display = if let Some(layout) = &row.layout {
            layout.hit(along, 0)
        } else {
            let (cell, past) = self.painter.cell_at(along);
            // In Insert mode the nearer side of a character. Otherwise the character itself.
            let cell = if self.insert && past >= 512 { cell + 1 } else { cell };
            cell.saturating_sub(row.from_cell).min(row.text.len())
        };
        Some(Pos::new(row.line, row.buffer_of(display)))
    }

    fn fits(&mut self, cx: &mut Cx, size: Size) {
        let scale = cx.scale();
        self.painter.measure(cx.text_system(), scale);
        let fit = (scale.physical_signed(size.height as i32) / self.painter.line_height.max(1)).max(0) as usize;
        let wider = size.width != self.width;
        self.width = size.width;
        self.scale = scale;
        if fit != self.fit || wider {
            self.fit = fit;
            self.resized = true;
            self.stale = true;
            let id = cx.id();
            cx.emit(Event::Changed(id));
        }
    }

    /// The caret rectangle for the input method.
    fn caret_rect(&self, scale: Scale) -> Rect {
        let Some(caret) = self.caret else {
            return Rect::default();
        };
        let x = scale.logical_toward_zero(self.gutter + caret.x - self.left);
        Rect::new(x, self.row_top(caret.row, scale), 2, self.row_height_logical(scale))
    }

    fn push(&mut self, cx: &mut Cx, input: ViewInput) -> Handled {
        self.input.push(input);
        let id = cx.id();
        cx.emit(Event::Changed(id));
        Handled::Yes
    }

    fn paint_row(&self, cx: &mut PaintCx, at: usize, row: &Row, widths: core::ops::Range<i32>) {
        let scale = cx.scale();
        let line_height = self.painter.line_height;
        let top = at as i32 * line_height;
        let origin_x = self.gutter - self.left;
        let theme_ink = cx.theme().ink;
        let selection = cx.theme().selection;
        let selection_ink = cx.theme().selection_ink;
        let band = |x: i32, width: u32| Bounds { x: origin_x + x, y: top, width, height: line_height as u32 };
        // What's behind the text.
        if row.layout.is_none() {
            let x_of = |display: u32| self.painter.cell_x(row.from_cell + display as usize);
            for (start, end) in &row.matches {
                cx.fill_physical(0, 0, band(x_of(*start), (x_of(*end) - x_of(*start)) as u32), MATCH);
            }
            if let Some((start, end)) = row.selected {
                cx.fill_physical(0, 0, band(x_of(start), (x_of(end) - x_of(start)) as u32), selection);
            }
            // Only the bytes that show. A glyph's overhang is a pixel or so.
            let first = (scale.physical_signed(widths.start) - origin_x - self.painter.cells_width(1) as i32).max(0);
            let last = scale.physical_signed(widths.end) - origin_x + self.painter.cells_width(1) as i32;
            let (first_cell, _) = self.painter.cell_at(first);
            let (last_cell, _) = self.painter.cell_at(last.max(0));
            let bytes = row.text.as_bytes();
            let start = first_cell.saturating_sub(row.from_cell).min(bytes.len());
            let stop = (last_cell + 1).saturating_sub(row.from_cell).min(bytes.len());
            for (display, byte) in bytes.iter().copied().enumerate().take(stop).skip(start) {
                if byte == b' ' {
                    continue;
                }
                let selected = row.selected.is_some_and(|(from, to)| (display as u32) >= from && (display as u32) < to);
                let color = if selected { selection_ink } else { color_of(row.inks[display], theme_ink) };
                self.painter.draw(cx, byte, row.from_cell + display, (origin_x, top + self.painter.raise), color);
            }
            return;
        }
        let Some(layout) = &row.layout else { return };
        let offset = self.painter.baseline - layout.baseline();
        for (start, end) in &row.matches {
            for rect in layout.rects(*start as usize..*end as usize) {
                cx.fill_physical(0, 0, band(rect.x, rect.width), MATCH);
            }
        }
        for rect in &row.selected_rects {
            cx.fill_physical(0, 0, band(rect.x, rect.width), selection);
        }
        let logical_x = scale.logical_toward_zero(origin_x);
        let logical_y = scale.logical_floor(top + offset);
        let gutter = scale.logical_toward_zero(self.gutter);
        let clip = Rect::new(
            gutter,
            scale.logical_toward_zero(top),
            self.width.saturating_sub(gutter as u32),
            scale.logical_toward_zero(line_height) as u32,
        );
        cx.rich_text_within(layout, logical_x, logical_y, theme_ink, None, clip);
        for rect in &row.selected_rects {
            cx.rich_text(layout, logical_x, logical_y, selection_ink, None, Some(*rect));
        }
    }

    fn paint_gutter(&self, cx: &mut PaintCx, rows: core::ops::Range<usize>, cursor_line: usize) {
        let scale = cx.scale();
        let line_height = self.painter.line_height;
        let heights = scale.logical_toward_zero(rows.start as i32 * line_height)..scale.logical_ceil(rows.end as i32 * line_height);
        let face = GUTTER;
        let gutter = scale.logical_toward_zero(self.gutter) as u32;
        cx.fill(Rect::new(0, heights.start, gutter, (heights.end - heights.start) as u32), face);
        if self.gutter_cells == 0 {
            return;
        }
        let ink = cx.theme().detail_ink;
        for at in rows {
            let Some(row) = self.rows.get(at) else { break };
            let mut number = if self.relative && row.line != cursor_line {
                row.line.abs_diff(cursor_line)
            } else {
                row.line + 1
            };
            let top = at as i32 * line_height;
            if let Some(severity) = row.mark {
                let color = if severity == 1 { MARK_ERROR } else { MARK_OTHER };
                cx.fill_physical(0, 0, Bounds { x: 0, y: top, width: scale.physical(3), height: line_height as u32 }, color);
            }
            let mut cell = self.gutter_cells.saturating_sub(2);
            loop {
                let digit = b'0' + (number % 10) as u8;
                self.painter.draw(cx, digit, cell, (0, top + self.painter.raise), ink);
                number /= 10;
                if number == 0 || cell == 0 {
                    break;
                }
                cell -= 1;
            }
        }
    }

    fn paint_caret(&self, cx: &mut PaintCx, caret: CaretPlace, row: &Row) {
        let line_height = self.painter.line_height;
        let top = caret.row as i32 * line_height;
        let origin_x = self.gutter - self.left;
        let ink = cx.theme().caret;
        let paper = cx.theme().paper;
        let bounds = Bounds { x: origin_x + caret.x, y: top, width: caret.width, height: line_height as u32 };
        if caret.bar {
            if self.current {
                cx.fill_physical(0, 0, bounds, ink);
            }
            return;
        }
        if !(self.current && cx.focused()) {
            // An outline when another pane or window has the keyboard.
            let edges = [
                Bounds { height: 1, ..bounds },
                Bounds { y: bounds.y + bounds.height as i32 - 1, height: 1, ..bounds },
                Bounds { width: 1, ..bounds },
                Bounds { x: bounds.x + bounds.width as i32 - 1, width: 1, ..bounds },
            ];
            for edge in edges {
                cx.fill_physical(0, 0, edge, ink);
            }
            return;
        }
        cx.fill_physical(0, 0, bounds, ink);
        match &row.layout {
            None => {
                let bytes = row.text.as_bytes();
                for (display, byte) in bytes.iter().enumerate().take(caret.to).skip(caret.from) {
                    self.painter.draw(cx, *byte, row.from_cell + display, (origin_x, top + self.painter.raise), paper);
                }
            }
            Some(layout) => {
                let scale = cx.scale();
                let offset = self.painter.baseline - layout.baseline();
                let only = Bounds { x: caret.x, y: -line_height, width: caret.width, height: line_height as u32 * 3 };
                let (x, y) = (scale.logical_toward_zero(origin_x), scale.logical_floor(top + offset));
                cx.rich_text(layout, x, y, paper, None, Some(only));
            }
        }
    }
}

/// The cells of two ASCII lines that differ, as a start and an end.
fn differing_cells(old: &Row, new: &Row) -> Option<(usize, usize)> {
    let (a, b) = (old.text.as_bytes(), new.text.as_bytes());
    let longest = a.len().max(b.len());
    let same_at = |at: usize| a.get(at) == b.get(at) && old.inks.get(at) == new.inks.get(at);
    let first = (0..longest).find(|at| !same_at(*at))?;
    if a.len() != b.len() {
        return Some((first, longest));
    }
    let last = (first..longest).rev().find(|at| !same_at(*at)).unwrap_or(first);
    Some((first, last + 1))
}

/// Puts what's being composed into a line's display copy at the cursor, underlined, and shapes it as it must be.
fn splice_composition(text_system: &mut TextSystem, row: &mut Row, col: usize, preedit: Option<&Preedit>, scale: Scale) {
    let Some(preedit) = preedit else { return };
    let at = row.display_of(col);
    row.text.insert_str(at, &preedit.utf8);
    let added = preedit.utf8.len();
    let mut inks = Vec::with_capacity(row.inks.len() + added);
    inks.extend_from_slice(&row.inks[..at]);
    inks.resize(at + added, PLAIN_INK);
    inks.extend_from_slice(&row.inks[at..]);
    row.inks = inks;
    row.composing = Some((at as u32, (at + added) as u32));
    row.layout = Some(shape(text_system, &row.text, &row.inks, row.composing, scale));
    row.stale = true;
}

/// Works out what's selected on a row.
fn select_row(row: &mut Row, selection: Option<(VisualKind, Pos, Pos, bool)>, tabstop: usize, buffer: &Buffer) {
    row.selected = None;
    row.selected_rects.clear();
    let Some((kind, a, b, to_end)) = selection else {
        return;
    };
    let (first, last) = if a <= b { (a, b) } else { (b, a) };
    if row.line < first.line || row.line > last.line {
        return;
    }
    let text_end = row.text.len() as u32;
    let line = buffer.line(row.line);
    let range = match kind {
        VisualKind::Line => (0, text_end + 1),
        VisualKind::Char => {
            let start = if row.line == first.line { row.display_of(first.col) as u32 } else { 0 };
            let end = if row.line == last.line {
                row.display_of(next_grapheme(&line, last.col)) as u32 + u32::from(last.col >= line.len())
            } else {
                text_end + 1
            };
            (start, end)
        }
        VisualKind::Block => {
            let vcol_a = vcol_of(&buffer.line(a.line), a.col, tabstop);
            let vcol_b = vcol_of(&buffer.line(b.line), b.col, tabstop);
            let (low, high) = (vcol_a.min(vcol_b), vcol_a.max(vcol_b));
            let start_col = col_at_vcol(&line, low, tabstop);
            let start = row.display_of(start_col) as u32;
            let end = if to_end {
                text_end + 1
            } else {
                let end_col = col_at_vcol(&line, high, tabstop);
                row.display_of(next_grapheme(&line, end_col)) as u32
            };
            (start, end)
        }
    };
    if range.1 <= range.0 {
        return;
    }
    row.selected = Some(range);
    if let Some(layout) = &row.layout {
        let end = (range.1 as usize).min(row.text.len());
        let mut rects = layout.rects(range.0 as usize..end);
        if range.1 as usize > row.text.len() {
            // Past the end of the line, a cell's worth for the line break.
            let width = layout.width() as i32;
            rects.push(Bounds { x: width, y: 0, width: 8, height: layout.height() });
        }
        row.selected_rects = rects;
    }
}

impl Widget for CodeEditor {
    fn rescale(&mut self, cx: &mut Cx) {
        // The painter measures again at the new scale, and every row is made again at the program's next sync.
        self.stale = true;
        for row in &mut self.rows {
            row.stale = true;
        }
        self.caret = None;
        self.left = self.scale.rescale(self.left, cx.scale());
        self.scale = cx.scale();
        self.resized = true;
        let id = cx.id();
        cx.emit(Event::Changed(id));
    }
    fn text_snapshot(&self) -> Option<oscar_ui::input::TextState> {
        let caret = self.caret_rect(Scale::ONE);
        Some(oscar_ui::input::TextState {
            widget: 0,
            revision: 0,
            options: oscar_ui::input::InputOptions {
                purpose: oscar_ui::input::Purpose::Code,
                literal: true,
                multiline: true,
                action: oscar_ui::input::EnterAction::Newline,
                ..Default::default()
            },
            context: String::new(),
            anchor: 0,
            focus: 0,
            caret,
            complete: false,
        })
    }

    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let scale = cx.scale();
        self.painter.measure(cx.text_system(), scale);
        let row = self.painter.line_height as u32;
        Size {
            width: proposal.width.unwrap_or(cx.to_logical(self.painter.cells_width(80))),
            height: proposal.height.unwrap_or(cx.to_logical(row * 24)),
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // A hidden page has no room, and keeps what it knows for when it shows again.
        if size.width == 0 || size.height == 0 {
            self.stale = true;
            return;
        }
        self.fits(cx, size);
    }
    fn paint(&self, cx: &mut PaintCx) {
        let scale = cx.scale();
        let line_height = self.painter.line_height.max(1);
        let heights = cx.visible_heights();
        let widths = cx.visible_widths();
        let first = (scale.physical_signed(heights.start) / line_height).max(0) as usize;
        let last = ((scale.physical_signed(heights.end) + line_height - 1) / line_height).max(0) as usize;
        let last = last.min(self.fit + 1);
        let paper = cx.theme().paper;
        cx.fill(Rect::new(widths.start, heights.start, (widths.end - widths.start) as u32, (heights.end - heights.start) as u32), paper);
        for at in first..last.min(self.rows.len()) {
            self.paint_row(cx, at, &self.rows[at], widths.clone());
        }
        if scale.physical_signed(widths.start) < self.gutter {
            self.paint_gutter(cx, first..last, self.cursor_line);
        }
        if let Some(caret) = self.caret
            && let Some(row) = self.rows.get(caret.row)
        {
            self.paint_caret(cx, caret, row);
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn wants_tab(&self) -> bool {
        true
    }
    fn takes_commands(&self) -> bool {
        self.command_keys
    }
    fn text_input(&self) -> Option<TextInput> {
        // Composition belongs to typing. In Normal mode a key is a command.
        self.insert.then(|| TextInput { content_type: ContentType::Text, caret: self.caret_rect(Scale::ONE) })
    }
    fn semantics(&self) -> Semantics {
        Semantics { role: Role::TextField, name: self.name.clone(), value: String::from(&self.rope), ..Semantics::default() }
    }
    fn cursor(&self) -> Cursor {
        Cursor::IBeam
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::Key { key, mods } => {
                // Super is the desktop's. Ctrl is Vim's, apart from what goes between tabs, and Alt is for the menus.
                if mods.has(Mods::SUPER) || mods.has(Mods::ALT) {
                    return Handled::No;
                }
                match key {
                    UiKey::PageUp | UiKey::PageDown if mods.has(Mods::CTRL) => return Handled::No,
                    // Only Latin means anything here, so a chord on another layout comes again with its Latin key.
                    UiKey::Character(c) if !c.is_ascii() => return Handled::No,
                    UiKey::Function(_) => return Handled::No,
                    _ => {}
                }
                self.push(cx, ViewInput::Key(key, mods))
            }
            InputEvent::Text(text) => {
                self.preedit = None;
                self.preedit_changed = true;
                self.push(cx, ViewInput::Text(String::from(text)))
            }
            InputEvent::Preedit(preedit) => {
                self.preedit = (!preedit.utf8.is_empty()).then(|| preedit.clone());
                self.preedit_changed = true;
                let id = cx.id();
                cx.emit(Event::Changed(id));
                Handled::Yes
            }
            InputEvent::EndComposition => {
                if let Some(preedit) = self.preedit.take() {
                    self.preedit_changed = true;
                    self.push(cx, ViewInput::Text(preedit.utf8));
                    cx.end_composition();
                }
                Handled::Yes
            }
            InputEvent::Paste(text) => self.push(cx, ViewInput::Paste(String::from(text))),
            InputEvent::PointerDown { x, y, clicks } => {
                cx.capture_pointer();
                self.pointer_down = true;
                match self.place_at(x, y, cx) {
                    Some(place) => {
                        self.drag_at = place;
                        self.push(cx, ViewInput::Press(place, clicks))
                    }
                    None => Handled::Yes,
                }
            }
            InputEvent::PointerMove { x, y } => {
                if self.pointer_down
                    && let Some(place) = self.place_at(x, y, cx)
                    && place != self.drag_at
                {
                    self.drag_at = place;
                    return self.push(cx, ViewInput::Drag(place));
                }
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => {
                self.pointer_down = false;
                Handled::Yes
            }
            InputEvent::Wheel { delta } => self.push(cx, ViewInput::Wheel(delta)),
            InputEvent::FocusIn | InputEvent::FocusOut => {
                if let Some(caret) = self.caret {
                    self.repaint_caret(cx, caret);
                }
                if matches!(event, InputEvent::FocusIn) {
                    return self.push(cx, ViewInput::Focus);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

/// The cursor's place in the status row: a few digits, only those that change being drawn.
pub struct Ruler {
    painter: AsciiPainter,
    text: String,
    cells: usize,
}

impl Ruler {
    pub fn new() -> Self {
        Self { painter: AsciiPainter::new(), text: String::new(), cells: 16 }
    }

    /// Says where the cursor is. Call through `Ui::update_in_place`.
    pub fn set(&mut self, cx: &mut Cx, line: usize, column: usize) {
        let new = format!("{line}:{column}");
        if new == self.text {
            return;
        }
        let scale = cx.scale();
        self.painter.measure(cx.text_system(), scale);
        self.painter.prepare(cx.text_system(), scale, new.as_bytes(), self.cells.saturating_sub(new.len()));
        // Right-aligned, so what's changed is counted from the right.
        let (old_bytes, new_bytes) = (self.text.as_bytes(), new.as_bytes());
        let longest = old_bytes.len().max(new_bytes.len());
        let mut changed_from = None;
        for from_right in 0..longest {
            let a = old_bytes.len().checked_sub(from_right + 1).map(|at| old_bytes[at]);
            let b = new_bytes.len().checked_sub(from_right + 1).map(|at| new_bytes[at]);
            if a != b {
                changed_from = Some(from_right);
            }
        }
        let first_right = (0..longest).find(|from_right| {
            let a = old_bytes.len().checked_sub(from_right + 1).map(|at| old_bytes[at]);
            let b = new_bytes.len().checked_sub(from_right + 1).map(|at| new_bytes[at]);
            a != b
        });
        self.text = new;
        if let (Some(last), Some(first)) = (changed_from, first_right) {
            let height = cx.size().height;
            let total = self.cells;
            let left = scale.logical_toward_zero(self.painter.cell_x(total.saturating_sub(last + 1)));
            let right = scale.logical_toward_zero(self.painter.cell_x(total - first)) + 1;
            cx.repaint_rect(Rect::new(left, 0, (right - left) as u32, height));
        }
    }
}

impl Default for Ruler {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Ruler {
    fn rescale(&mut self, cx: &mut Cx) {
        let scale = cx.scale();
        self.painter.measure(cx.text_system(), scale);
        let cells = self.cells.saturating_sub(self.text.len());
        self.painter.prepare(cx.text_system(), scale, self.text.as_bytes(), cells);
        cx.repaint();
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let scale = cx.scale();
        self.painter.measure(cx.text_system(), scale);
        let _ = proposal;
        Size { width: cx.to_logical(self.painter.cells_width(self.cells)), height: cx.to_logical(self.painter.line_height as u32) }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let ink = cx.theme().ink;
        let start = self.cells.saturating_sub(self.text.len());
        for (at, byte) in self.text.bytes().enumerate() {
            self.painter.draw(cx, byte, start + at, (0, self.painter.raise), ink);
        }
    }
    fn semantics(&self) -> Semantics {
        Semantics { role: Role::Label, name: self.text.clone(), ..Semantics::default() }
    }
}
