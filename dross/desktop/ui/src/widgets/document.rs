//! A long read-only text, such as a transcript: sections of styled blocks in one control, so
//! that a selection can cross them. All of it is shaped once and only what shows is drawn, the
//! way a list works; a block that didn't change keeps its shaping, and a new width only rewraps.
use super::Picture;
use crate::{
    Action, Anchor, Cursor, Cx, Event, Handled, InputEvent, Key, PaintCx, Proposal, Rect, Role,
    Scale, Semantics, Size, Widget,
};
use alloc::{string::String, sync::Arc, vec::Vec};
use core::ops::Range;
use oscar_desktop::canvas::Canvas;
use oscar_intl::Dir;
use oscar_text::{Align, Bounds, Family, RichLayout, Span, Style, TextLayout};

const INDENT: u32 = 18;
const QUOTE: u32 = 12;
const CHEVRON: u32 = 14;
const BOX_PAD: u32 = 4;
const BUTTON_PAD: u32 = 6;
const DRAG: i32 = 3;
const AUTOSCROLL_STEP: i32 = 24;
const AUTOSCROLL_EVERY: u64 = 50_000_000;
const COPIED_FOR: u64 = 1_500_000_000;
const CELL_PAD_X: u32 = 8;
const CELL_PAD_Y: u32 = 3;
/// The most room a picture takes, as the web client's thumbnails have.
pub const THUMB_WIDTH: u32 = 320;
pub const THUMB_HEIGHT: u32 = 240;

/// A line that opens or closes something, or does something when used.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockRow {
    /// What [`Activated::Row`] reports.
    pub key: String,
    /// Draws a chevron, pointing down when open.
    pub open: Option<bool>,
}

/// A place in a table. The cells of a row are consecutive blocks with rising columns. All columns
/// have the same width, as the web client's fixed table layout has them, and cells wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub column: u32,
    pub columns: u32,
}

/// One run of text, with how it's set. Its text is what's drawn, so anything from outside goes
/// through [`oscar_text::clean::display`] first, and span offsets refer to the result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub text: String,
    pub spans: Vec<Span>,
    /// Colors behind byte ranges of the text, as inline code has.
    pub fills: Vec<(Range<usize>, u32)>,
    /// Byte ranges that lead somewhere, with what [`Activated::Link`] reports.
    pub links: Vec<(Range<usize>, String)>,
    /// In logical pixels. `None` is the theme's size.
    pub size: Option<u32>,
    pub mono: bool,
    pub color: Option<u32>,
    /// A color across the whole width, with a little room around the text.
    pub background: Option<u32>,
    /// No room above and below the text in its background, for lines that make up one panel.
    pub flush: bool,
    /// Levels of list nesting.
    pub indent: u32,
    /// Levels of quotation, each with a bar.
    pub quote: u32,
    /// Hangs before the text in the last level of indent, as a bullet does.
    pub marker: String,
    /// Adds a button that copies this.
    pub copy: Option<String>,
    pub row: Option<BlockRow>,
    /// Shows only the first line, with an ellipsis if there's more.
    pub one_line: bool,
    /// A line across the width instead of text.
    pub rule: bool,
    /// Logical pixels of space above.
    pub above: u32,
    /// Stands this tall even when its text is shorter, so that what comes after it doesn't move
    /// when something of a known size appears in its place.
    pub min_height: u32,
    pub align: Align,
    pub cell: Option<Cell>,
    /// Shows this instead of the text, which stays what's named and copied.
    pub image: Option<Arc<Picture>>,
    /// What [`Activated::Image`] reports when the picture is clicked. Without it, a click just selects.
    pub image_key: Option<String>,
    /// What to say when the pointer rests on it.
    pub tip: Option<String>,
}
impl Block {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// A part of the document, replaced as a whole. The key says which part it still is when the
/// document changes around it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Section {
    pub key: String,
    pub blocks: Vec<Block>,
}

/// What was just used, after [`Event::Activated`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activated {
    Row(String),
    Link(String),
    Image(String),
}

/// What's at the top of the view, for coming back to it: a section's key, and how far down in that
/// section the top of the view is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPlace {
    pub key: String,
    pub offset: u32,
}

struct Laid {
    block: Block,
    layout: Option<RichLayout>,
    marker: Option<TextLayout>,
    /// Relative to the section, in logical pixels.
    y: u32,
    height: u32,
    text_x: i32,
    text_y: u32,
    room: u32,
    /// A table cell's box.
    box_x: i32,
    box_width: u32,
    /// The picture at the size it shows.
    scaled: Option<Canvas>,
}
impl Laid {
    fn new(block: Block) -> Self {
        Self {
            block,
            layout: None,
            marker: None,
            y: 0,
            height: 0,
            text_x: 0,
            text_y: 0,
            room: 0,
            box_x: 0,
            box_width: 0,
            scaled: None,
        }
    }
    fn is_rtl(&self) -> bool {
        self.layout.as_ref().is_some_and(RichLayout::is_rtl)
    }
}

struct Laidout {
    key: String,
    id: u64,
    blocks: Vec<Laid>,
    y: u32,
    height: u32,
}

/// A place in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    section: usize,
    block: usize,
    byte: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Control {
    Row(usize, usize),
    Link(usize, usize, usize),
    Copy(usize, usize),
    Image(usize, usize),
}

/// Where to scroll to once things have their places.
enum ScrollTarget {
    Section { key: String, center: bool },
    Place(DocumentPlace),
}

struct Press {
    x: i32,
    y: i32,
    control: Option<Control>,
    /// The pointer's height in the scrolled view, for extending while the view moves.
    view_y: i32,
    x_now: i32,
    moved: bool,
}

/// Styled text to read and select, usually inside a `Scroll`.
pub struct Document {
    sections: Vec<Laidout>,
    next_id: u64,
    width: u32,
    height: u32,
    /// How far in from each side the text is, as of the last layout.
    padding: u32,
    /// How far in from the top and bottom, which is the least for the sides.
    margin: u32,
    /// The longest a line gets. In a wider view, the text keeps to the middle.
    most_width: Option<u32>,
    anchor: Option<Pos>,
    focus: Option<Pos>,
    press: Option<Press>,
    active: Option<usize>,
    activated: Option<Activated>,
    copied: Option<(usize, usize)>,
    copy_label: Option<TextLayout>,
    copied_label: Option<TextLayout>,
    copy_name: String,
    ellipsis: Option<TextLayout>,
    autoscrolling: bool,
    scale: Scale,
    /// The section under the pointer, whose Copy buttons show.
    hover: Option<usize>,
    /// What's under the pointer, for what it should look like.
    pointer_shape: Cursor,
    /// How far down the top of the view is, as of the last layout.
    view_top: u32,
    scroll_target: Option<ScrollTarget>,
    /// How many blocks have been shaped, to show what a long document costs.
    shaped: u64,
    /// The most room a picture takes, in logical pixels. A thumbnail is what a document has
    /// always shown, and what every existing layout was made with.
    picture: (u32, u32),
}

impl Document {
    pub fn new() -> Self {
        Self {
            sections: Vec::new(),
            next_id: 1,
            width: 0,
            height: 0,
            padding: 6,
            margin: 6,
            most_width: None,
            anchor: None,
            focus: None,
            press: None,
            active: None,
            activated: None,
            copied: None,
            copy_label: None,
            copied_label: None,
            copy_name: String::new(),
            ellipsis: None,
            autoscrolling: false,
            scale: Scale::ONE,
            hover: None,
            pointer_shape: Cursor::Arrow,
            view_top: 0,
            scroll_target: None,
            shaped: 0,
            picture: (THUMB_WIDTH, THUMB_HEIGHT),
        }
    }
    pub fn padding(mut self, padding: u32) -> Self {
        self.padding = padding;
        self.margin = padding;
        self
    }
    /// Keeps lines to this length, as a long line is hard to read: in a wider view, the text keeps to the middle.
    pub fn most_width(mut self, width: u32) -> Self {
        self.most_width = Some(width);
        self
    }
    /// Lets a picture be shown this large. The default is [THUMB_WIDTH]×[THUMB_HEIGHT]; a
    /// document whose pictures are its content asks for the room they need. Nothing is ever
    /// drawn larger than it is.
    pub fn picture_bounds(mut self, width: u32, height: u32) -> Self {
        self.picture = (width.max(1), height.max(1));
        self
    }

    fn laid_section(&mut self, section: Section) -> Laidout {
        let id = self.next_id;
        self.next_id += 1;
        Laidout {
            key: section.key,
            id,
            blocks: section.blocks.into_iter().map(Laid::new).collect(),
            y: 0,
            height: 0,
        }
    }

    /// Replaces everything, keeping what's already shaped for blocks that didn't change, and the
    /// selection if the blocks at its ends are still there. Call through `Ui::update`.
    pub fn set_sections(&mut self, sections: Vec<Section>) {
        let mut old: Vec<Option<Laidout>> = core::mem::take(&mut self.sections)
            .into_iter()
            .map(Some)
            .collect();
        let selection = self.anchor.zip(self.focus).map(|(a, f)| {
            let key = |p: Pos| {
                old.get(p.section)
                    .and_then(|s| s.as_ref())
                    .map(|s| s.key.clone())
            };
            let text = |p: Pos| {
                old.get(p.section)
                    .and_then(|s| s.as_ref())
                    .and_then(|s| s.blocks.get(p.block))
                    .map(|b| b.block.clone())
            };
            ((a, key(a), text(a)), (f, key(f), text(f)))
        });
        for section in sections {
            let at = old
                .iter()
                .position(|o| o.as_ref().is_some_and(|o| o.key == section.key));
            let laid = match at.and_then(|at| old[at].take()) {
                Some(previous) => {
                    let mut laid = self.laid_section(section);
                    laid.id = previous.id;
                    reuse(previous, &mut laid);
                    laid
                }
                None => self.laid_section(section),
            };
            self.sections.push(laid);
        }
        let keep = |end: &(Pos, Option<String>, Option<Block>), sections: &[Laidout]| {
            let (pos, key, block) = end;
            let at = sections.iter().position(|s| Some(&s.key) == key.as_ref())?;
            let same = sections[at].blocks.get(pos.block).map(|b| &b.block) == block.as_ref();
            same.then_some(Pos {
                section: at,
                ..*pos
            })
        };
        let kept = selection
            .and_then(|(a, f)| keep(&a, &self.sections).zip(keep(&f, &self.sections)));
        (self.anchor, self.focus) = kept.unzip();
        self.active = None;
        self.copied = None;
        self.hover = None;
    }

    /// Replaces the section with this key, or adds one at the end. Call through `Ui::update`.
    pub fn set_section(&mut self, section: Section) {
        match self.sections.iter().position(|s| s.key == section.key) {
            Some(at) => {
                let first_change = section
                    .blocks
                    .iter()
                    .zip(&self.sections[at].blocks)
                    .position(|(a, b)| *a != b.block)
                    .unwrap_or(
                        section
                            .blocks
                            .len()
                            .min(self.sections[at].blocks.len()),
                    );
                let changed = Pos {
                    section: at,
                    block: first_change,
                    byte: 0,
                };
                let touches = |p: Option<Pos>| p.is_some_and(|p| p.section == at && p >= changed);
                if touches(self.anchor) || touches(self.focus) {
                    self.anchor = None;
                    self.focus = None;
                }
                let mut laid = self.laid_section(section);
                let previous = core::mem::replace(&mut self.sections[at], Laidout {
                    key: String::new(),
                    id: 0,
                    blocks: Vec::new(),
                    y: 0,
                    height: 0,
                });
                laid.id = previous.id;
                reuse(previous, &mut laid);
                self.sections[at] = laid;
            }
            None => {
                let laid = self.laid_section(section);
                self.sections.push(laid);
            }
        }
    }

    /// Puts this section before another, or at the end if there's no such other, or replaces the one with its key where
    /// that is. What's shaped of the others stays. Call through `Ui::update`.
    pub fn insert_section(&mut self, section: Section, before: &str) {
        if self.sections.iter().any(|s| s.key == section.key) {
            return self.set_section(section);
        }
        let at = self.sections.iter().position(|s| s.key == before).unwrap_or(self.sections.len());
        let laid = self.laid_section(section);
        self.sections.insert(at, laid);
        self.shift_from(at, 1);
    }

    /// Takes away the section with this key, if there is one. Call through `Ui::update`.
    pub fn remove_section(&mut self, key: &str) {
        let Some(at) = self.sections.iter().position(|s| s.key == key) else {
            return;
        };
        self.sections.remove(at);
        if [self.anchor, self.focus].iter().flatten().any(|p| p.section == at) {
            self.anchor = None;
            self.focus = None;
        }
        self.shift_from(at, -1);
    }

    /// The section with this key is known by another from now on, keeping its place and what's shaped. Call through
    /// `Ui::update`.
    pub fn rename_section(&mut self, from: &str, to: &str) {
        if let Some(section) = self.sections.iter_mut().find(|s| s.key == from) {
            section.key = String::from(to);
        }
    }

    /// Sections from this one on have moved by this much. What holds a section's place follows it, and what's pressed or
    /// shown for a moment is let go.
    fn shift_from(&mut self, at: usize, by: isize) {
        for pos in [&mut self.anchor, &mut self.focus].into_iter().flatten() {
            if pos.section >= at {
                pos.section = pos.section.saturating_add_signed(by);
            }
        }
        self.active = None;
        self.copied = None;
        self.hover = None;
    }

    pub fn clear(&mut self) {
        self.sections.clear();
        self.anchor = None;
        self.focus = None;
        self.press = None;
        self.active = None;
        self.copied = None;
        self.hover = None;
    }

    /// What was just used. Call through `Ui::update` after [`Event::Activated`].
    pub fn take_activated(&mut self) -> Option<Activated> {
        self.activated.take()
    }

    /// Where a section is, in the document's own heights.
    pub fn section_rect(&self, key: &str) -> Option<Rect> {
        let section = self.sections.iter().find(|s| s.key == key)?;
        Some(Rect::new(0, section.y as i32, self.width, section.height))
    }

    /// The section at this height, as `Event::ContextMenu` reports one, if there is one there.
    pub fn section_at(&self, y: i32) -> Option<&str> {
        let y = u32::try_from(y).ok()?;
        let section = self.sections.iter().find(|s| y >= s.y && y < s.y + s.height)?;
        Some(&section.key)
    }

    /// What's at the top of the view, as of the last layout, or the first section after a gap there.
    pub fn first_visible(&self) -> Option<DocumentPlace> {
        let top = self.view_top;
        let at = self.sections.partition_point(|s| s.y + s.height <= top);
        let section = self.sections.get(at)?;
        Some(DocumentPlace { key: section.key.clone(), offset: top.saturating_sub(section.y) })
    }

    /// Scrolls the nearest `Scroll` to a section, once it's laid out: its top to the top of the view,
    /// or its middle to the middle. Call through `Ui::update`.
    pub fn scroll_to_section(&mut self, cx: &mut Cx, key: &str, center: bool) {
        self.scroll_target = Some(ScrollTarget::Section { key: String::from(key), center });
        cx.relayout();
    }

    /// Scrolls back to what [`Document::first_visible`] found, if its section is still here. Call
    /// through `Ui::update`.
    pub fn scroll_to_place(&mut self, cx: &mut Cx, place: &DocumentPlace) {
        self.scroll_target = Some(ScrollTarget::Place(place.clone()));
        cx.relayout();
    }

    /// How many blocks have been shaped, from the first: to show what a change costs.
    pub fn shaped(&self) -> u64 {
        self.shaped
    }

    /// The selected text, with paragraphs apart and tight lines together.
    pub fn selected_text(&self) -> String {
        let mut out = String::new();
        let Some((start, end)) = self.ordered() else {
            return out;
        };
        let mut last: Option<(usize, usize)> = None;
        for (s, section) in self.sections.iter().enumerate().take(end.section + 1).skip(start.section) {
            for (b, laid) in section.blocks.iter().enumerate() {
                // An empty cell still holds its column's place.
                let empty_cell = laid.block.cell.is_some() && laid.block.text.is_empty() && self.within(s, b);
                let range = self.range_in(s, b, laid);
                if range.is_none() && !empty_cell {
                    continue;
                }
                let range = range.unwrap_or(0..0);
                if last.is_some() {
                    out.push_str(if laid.block.cell.is_some_and(|c| c.column > 0) {
                        "\t"
                    } else if last.is_some_and(|l| l.0 == s) && laid.block.above == 0 {
                        "\n"
                    } else {
                        "\n\n"
                    });
                }
                out.push_str(laid.block.text.get(range).unwrap_or(""));
                last = Some((s, b));
            }
        }
        out
    }

    /// Names of what can be used, in order: the numbering [`Action::Choose`] takes.
    pub fn controls(&self) -> Vec<String> {
        self.control_list()
            .into_iter()
            .map(|control| match control {
                Control::Row(s, b) => self.sections[s].blocks[b].block.text.clone(),
                Control::Link(s, b, l) => {
                    let block = &self.sections[s].blocks[b].block;
                    block.text.get(block.links[l].0.clone()).unwrap_or("").into()
                }
                Control::Copy(..) => self.copy_name.clone(),
                Control::Image(s, b) => self.sections[s].blocks[b].block.text.clone(),
            })
            .collect()
    }

    /// Where a control is, relative to this control's corner.
    pub fn control_rect(&self, index: usize) -> Option<Rect> {
        let list = self.control_list();
        Some(self.rect_of(list.get(index)?))
    }

    /// The pictures showing, each with its name and where it is, relative to this control's corner.
    pub fn pictures(&self) -> Vec<(String, Rect)> {
        let mut out = Vec::new();
        for (s, section) in self.sections.iter().enumerate() {
            for (b, laid) in section.blocks.iter().enumerate() {
                if let Some(rect) = self.picture_rect(s, b) {
                    out.push((laid.block.text.clone(), rect));
                }
            }
        }
        out
    }

    /// Where a block's picture is, if it has one showing.
    fn picture_rect(&self, s: usize, b: usize) -> Option<Rect> {
        let laid = &self.sections[s].blocks[b];
        let canvas = laid.scaled.as_ref()?;
        let scale = self.scale;
        let (w, h) = (scale.logical(canvas.width()), scale.logical(canvas.height()));
        Some(Rect::new(self.picture_x(laid, w), self.top_of(s, b) + 1, w, h))
    }

    fn picture_x(&self, laid: &Laid, width: u32) -> i32 {
        if laid.is_rtl() { laid.text_x + laid.room as i32 - width as i32 - 1 } else { laid.text_x + 1 }
    }

    /// Where this text first shows, relative to this control's corner: its first line's part.
    pub fn text_rect(&self, text: &str) -> Option<Rect> {
        for section in &self.sections {
            for laid in &section.blocks {
                let Some(at) = laid.block.text.find(text) else {
                    continue;
                };
                let first = *laid.layout.as_ref()?.rects(at..at + text.len()).first()?;
                let top = (section.y + laid.y + laid.text_y) as i32;
                return Some(self.logical(laid.text_x, top, first));
            }
        }
        None
    }

    /// Text geometry, which is physical and relative to a block's text, in this control's terms.
    fn logical(&self, x: i32, y: i32, r: Bounds) -> Rect {
        let scale = self.scale;
        Rect::new(
            x + scale.logical_floor(r.x),
            y + scale.logical_floor(r.y),
            scale.logical(r.width),
            scale.logical(r.height),
        )
    }

    fn control_list(&self) -> Vec<Control> {
        let mut out = Vec::new();
        for (s, section) in self.sections.iter().enumerate() {
            for (b, laid) in section.blocks.iter().enumerate() {
                if laid.block.row.is_some() {
                    out.push(Control::Row(s, b));
                }
                if laid.block.image_key.is_some() && laid.scaled.is_some() {
                    out.push(Control::Image(s, b));
                }
                for l in 0..laid.block.links.len() {
                    out.push(Control::Link(s, b, l));
                }
                if laid.block.copy.is_some() {
                    out.push(Control::Copy(s, b));
                }
            }
        }
        out
    }

    fn top_of(&self, s: usize, b: usize) -> i32 {
        let section = &self.sections[s];
        (section.y + section.blocks.get(b).map_or(0, |l| l.y)) as i32
    }

    fn rect_of(&self, control: &Control) -> Rect {
        match *control {
            Control::Row(s, b) => {
                let laid = &self.sections[s].blocks[b];
                Rect::new(self.padding as i32, self.top_of(s, b), self.width.saturating_sub(self.padding * 2), laid.height)
            }
            Control::Link(s, b, l) => {
                let laid = &self.sections[s].blocks[b];
                let range = laid.block.links[l].0.clone();
                let top = self.top_of(s, b) + laid.text_y as i32;
                laid.layout
                    .as_ref()
                    .and_then(|layout| layout.rects(range).into_iter().next())
                    .map_or(Rect::new(0, top, 0, 0), |r| {
                        self.logical(laid.text_x, top, r)
                    })
            }
            Control::Copy(s, b) => self.copy_rect(s, b),
            Control::Image(s, b) => self.picture_rect(s, b).unwrap_or_default(),
        }
    }

    fn copy_size(&self) -> (u32, u32) {
        // As wide as its wider label, so saying it copied doesn't change or overflow it.
        let scale = self.scale;
        let wide = [&self.copy_label, &self.copied_label]
            .iter()
            .filter_map(|l| l.as_ref().map(TextLayout::width))
            .max()
            .unwrap_or(0);
        let high = self.copy_label.as_ref().map_or(0, TextLayout::height);
        (scale.logical(wide) + BUTTON_PAD * 2, scale.logical(high) + 2)
    }

    fn copy_rect(&self, s: usize, b: usize) -> Rect {
        let laid = &self.sections[s].blocks[b];
        let (w, h) = self.copy_size();
        let inner = if laid.block.background.is_some() { BOX_PAD } else { 0 };
        let right = self.width.saturating_sub(self.padding + inner);
        let x = if laid.is_rtl() { (self.padding + inner) as i32 } else { right.saturating_sub(w) as i32 };
        Rect::new(x, self.top_of(s, b) + inner as i32, w, h)
    }

    fn ordered(&self) -> Option<(Pos, Pos)> {
        let (a, f) = (self.anchor?, self.focus?);
        Some(if a <= f { (a, f) } else { (f, a) })
    }

    fn within(&self, s: usize, b: usize) -> bool {
        self.ordered().is_some_and(|(start, end)| {
            (s, b) >= (start.section, start.block) && (s, b) <= (end.section, end.block)
        })
    }

    /// The selected part of a block, if any.
    fn range_in(&self, s: usize, b: usize, laid: &Laid) -> Option<Range<usize>> {
        let (start, end) = self.ordered()?;
        let at = (s, b);
        if at < (start.section, start.block) || at > (end.section, end.block) {
            return None;
        }
        let from = if at == (start.section, start.block) { start.byte } else { 0 };
        let to = if at == (end.section, end.block) { end.byte } else { laid.block.text.len() };
        (from < to).then_some(from..to)
    }

    fn style<'a>(block: &Block, scale: Scale, theme_size: u32, locale: &'a str) -> Style<'a> {
        Style {
            size: scale.text_size(block.size.unwrap_or(theme_size)),
            family: if block.mono { Family::Mono } else { Family::Sans },
            locale: Some(locale),
            align: block.align,
            ..Style::default()
        }
    }

    fn lay_out(&mut self, cx: &mut Cx, width: u32) {
        let rewrap = self.width != width;
        self.width = width;
        let size = cx.theme().text_size;
        let scale = cx.scale();
        self.scale = scale;
        if self.copy_label.is_none() {
            let (copy, copied) = (cx.format(&crate::m::copy()), cx.format(&crate::m::copied()));
            let (text, small) = cx.interface_text(size.saturating_sub(1));
            self.copy_label = Some(text.layout(&copy, &small, None));
            self.copied_label = Some(text.layout(&copied, &small, None));
            let (text, style) = cx.content_text(size);
            self.ellipsis = Some(text.layout("…", &style, None));
            self.copy_name = copy;
        }
        let (copy_w, copy_h) = self.copy_size();
        let ellipsis = self
            .ellipsis
            .as_ref()
            .map_or(0, |e| cx.to_logical(e.width()));
        self.padding = self.most_width.map_or(self.margin, |most| {
            self.margin.max(width.saturating_sub(most) / 2)
        });
        let padding = self.padding;
        let (picture_w, picture_h) = self.picture;
        let mirrored = cx.direction() == Dir::Rtl;
        let mut y = self.margin;
        for section in &mut self.sections {
            section.y = y;
            let mut inner = 0;
            // The row being laid out: its first block and the tallest of its cells so far.
            let mut row = (0, 0);
            for at in 0..section.blocks.len() {
                let next_column = section.blocks.get(at + 1).and_then(|n| n.block.cell).map(|c| c.column);
                let laid = &mut section.blocks[at];
                let cell = laid.block.cell;
                let in_row = cell.is_some_and(|c| c.column > 0);
                if !in_row && at != 0 {
                    inner += laid.block.above;
                }
                laid.y = inner;
                let block = &laid.block;
                if block.rule {
                    laid.height = 1;
                    inner += 1;
                    continue;
                }
                let boxed = if block.background.is_some() { BOX_PAD } else { 0 };
                let boxed_y = if block.flush { 0 } else { boxed };
                let gutter = block.indent * INDENT + block.quote * QUOTE;
                let chevron = if block.row.as_ref().is_some_and(|r| r.open.is_some()) { CHEVRON } else { 0 };
                // Code keeps its width and has its button on a line of its own.
                let beside = if block.copy.is_some() && !block.mono { copy_w + BUTTON_PAD } else { 0 };
                let tail = if block.one_line { ellipsis } else { 0 };
                let mut room = width
                    .saturating_sub(padding * 2 + boxed * 2 + gutter + chevron + beside + tail)
                    .max(8);
                if let Some(cell) = cell {
                    let (x, w) = cell_box(cell, padding + gutter, width.saturating_sub(padding * 2 + gutter), mirrored);
                    laid.box_x = x;
                    laid.box_width = w;
                    room = w.saturating_sub(CELL_PAD_X * 2 + 1).max(8);
                }
                let physical = scale.physical(room);
                let style = Self::style(block, scale, size, &cx.shared.language);
                let text = &mut cx.shared.text;
                match &mut laid.layout {
                    Some(layout) if rewrap || laid.room != room => layout.rewrap(Some(physical)),
                    Some(_) => {}
                    None => {
                        self.shaped += 1;
                        laid.layout = Some(text.layout_rich(&block.text, &style, &block.spans, Some(physical)));
                        laid.marker = (!block.marker.is_empty()).then(|| text.layout(&block.marker, &style, None));
                    }
                }
                let Some(layout) = &laid.layout else { continue };
                let rtl = layout.is_rtl();
                laid.room = room;
                let start = padding + boxed + gutter + chevron;
                let end = padding + boxed + beside + tail;
                laid.text_x = if rtl { end } else { start } as i32;
                laid.text_y = boxed_y + if block.copy.is_some() && block.mono { copy_h } else { 0 };
                let text_height = if block.one_line { layout.height_of(1) } else { layout.height() };
                let mut content = (scale.logical(text_height)).max(if beside != 0 { copy_h } else { 0 });
                if let Some(picture) = &block.image {
                    let (w, h) = picture.fit(room.saturating_sub(2).clamp(1, picture_w), picture_h);
                    let (pw, ph) = (scale.physical(w), scale.physical(h));
                    if laid.scaled.as_ref().is_none_or(|c| (c.width(), c.height()) != (pw, ph)) {
                        laid.scaled = scaled_canvas(picture, pw, ph);
                    }
                    if laid.scaled.is_some() {
                        content = h + 2;
                    }
                }
                if let Some(cell) = cell {
                    laid.text_x = laid.box_x + (CELL_PAD_X + 1) as i32;
                    laid.text_y = CELL_PAD_Y + 1;
                    let height = laid.text_y + content + CELL_PAD_Y + 1;
                    if cell.column == 0 || !in_row {
                        row = (at, 0);
                    }
                    row.1 = row.1.max(height);
                    // A row ends where the columns stop rising. Rows share their border.
                    if next_column.is_none_or(|n| n <= cell.column) {
                        for mate in &mut section.blocks[row.0..=at] {
                            mate.height = row.1;
                        }
                        inner += row.1 - u32::from(next_column == Some(0));
                    }
                    continue;
                }
                laid.height = (laid.text_y + content + boxed_y).max(block.min_height);
                inner += laid.height;
            }
            section.height = inner;
            y += inner;
            y += SECTION_GAP;
        }
        self.height = y.saturating_sub(SECTION_GAP).saturating_add(self.margin);
    }

    /// The block at a point, and the point in the terms of its text.
    fn block_at(&self, x: i32, y: i32) -> Option<(usize, usize, i32, i32)> {
        let y = y.max(0) as u32;
        let s = self
            .sections
            .partition_point(|s| s.y + s.height + SECTION_GAP <= y)
            .min(self.sections.len().checked_sub(1)?);
        let section = &self.sections[s];
        let local = y.saturating_sub(section.y);
        let b = section
            .blocks
            .partition_point(|l| l.y + l.height <= local)
            .min(section.blocks.len().checked_sub(1)?);
        let mut b = b;
        // The cells of a row share a height, so the column decides.
        while section.blocks[b].block.cell.is_some() {
            let here = &section.blocks[b];
            let inside = x >= here.box_x && x < here.box_x + here.box_width as i32;
            let rest = section.blocks.get(b + 1).filter(|n| n.block.cell.is_some_and(|c| c.column > 0));
            match rest {
                Some(_) if !inside => b += 1,
                _ => break,
            }
        }
        let laid = &section.blocks[b];
        let scale = self.scale;
        let lx = scale.physical_signed(x - laid.text_x);
        let ly = scale.physical_signed(local as i32 - (laid.y + laid.text_y) as i32);
        Some((s, b, lx, ly))
    }

    /// The place nearest a point.
    fn at(&self, x: i32, y: i32) -> Option<Pos> {
        let (section, block, lx, ly) = self.block_at(x, y)?;
        let laid = &self.sections[section].blocks[block];
        // A picture is one thing: the upper half is before it, the lower half after.
        if laid.scaled.is_some() {
            let after = ly > (self.scale.physical(laid.height) / 2) as i32;
            let byte = if after { laid.block.text.len() } else { 0 };
            return Some(Pos { section, block, byte });
        }
        let layout = laid.layout.as_ref()?;
        Some(Pos {
            section,
            block,
            byte: layout.hit(lx, ly.max(0)),
        })
    }

    /// What the pointer looks like at a point: a hand on a link, and an I-beam on text that selects.
    fn shape_at(&self, x: i32, y: i32) -> Cursor {
        match self.control_at(x, y) {
            Some(Control::Link(..)) => Cursor::Hand,
            Some(_) => Cursor::Arrow,
            None => match self.block_at(x, y) {
                Some((s, b, ..)) if self.sections[s].blocks[b].layout.is_some() => Cursor::IBeam,
                _ => Cursor::Arrow,
            },
        }
    }

    /// What can be used at a point, if anything.
    fn control_at(&self, x: i32, y: i32) -> Option<Control> {
        let (s, b, lx, ly) = self.block_at(x, y)?;
        let laid = &self.sections[s].blocks[b];
        let top = self.top_of(s, b);
        if y < top || y >= top + laid.height as i32 {
            return None;
        }
        if laid.block.copy.is_some() && self.copy_rect(s, b).contains(x, y) {
            return Some(Control::Copy(s, b));
        }
        if laid.block.image_key.is_some() && self.picture_rect(s, b).is_some_and(|r| r.contains(x, y)) {
            return Some(Control::Image(s, b));
        }
        if let Some(layout) = &laid.layout {
            for (l, (range, _)) in laid.block.links.iter().enumerate() {
                let inside = layout.rects(range.clone()).iter().any(|r| {
                    lx >= r.x && lx < r.x + r.width as i32 && ly >= r.y && ly < r.y + r.height as i32
                });
                if inside {
                    return Some(Control::Link(s, b, l));
                }
            }
        }
        laid.block.row.is_some().then_some(Control::Row(s, b))
    }

    fn activate(&mut self, cx: &mut Cx, control: &Control) {
        // What was pressed may have changed by the time it's released.
        if !self.control_list().contains(control) {
            return;
        }
        let id = cx.id();
        match *control {
            Control::Row(s, b) => {
                if let Some(row) = &self.sections[s].blocks[b].block.row {
                    self.activated = Some(Activated::Row(row.key.clone()));
                    cx.emit(Event::Activated(id));
                }
            }
            Control::Link(s, b, l) => {
                let url = self.sections[s].blocks[b].block.links[l].1.clone();
                self.activated = Some(Activated::Link(url));
                cx.emit(Event::Activated(id));
            }
            Control::Copy(s, b) => {
                if let Some(text) = &self.sections[s].blocks[b].block.copy {
                    cx.set_clipboard(text);
                    self.copied = Some((s, b));
                    cx.set_timer(COPIED_FOR);
                    cx.repaint_rect(self.copy_rect(s, b));
                }
            }
            Control::Image(s, b) => {
                if let Some(key) = &self.sections[s].blocks[b].block.image_key {
                    self.activated = Some(Activated::Image(key.clone()));
                    cx.emit(Event::Activated(id));
                }
            }
        }
    }

    /// Moves the view to where the program asked, now that everything has its place.
    fn go_to_target(&mut self, cx: &mut Cx) {
        let Some(target) = self.scroll_target.take() else {
            return;
        };
        let Some(view) = cx.view_rect() else {
            return;
        };
        let top = match target {
            ScrollTarget::Section { key, center } => self.section_rect(&key).map(|rect| {
                let middle = (rect.y + rect.h as i32 / 2 - view.h as i32 / 2).max(0);
                if center { middle } else { rect.y }
            }),
            ScrollTarget::Place(place) => self.section_rect(&place.key).map(|rect| rect.y + place.offset as i32),
        };
        if let Some(top) = top {
            cx.scroll_by(top - view.y);
        }
    }

    /// Redraws the blocks between two places.
    fn repaint_between(&self, cx: &mut Cx, a: Option<Pos>, b: Option<Pos>) {
        let Some(low) = a.into_iter().chain(b).min() else {
            return;
        };
        let Some(high) = a.into_iter().chain(b).max() else {
            return;
        };
        let top = self.top_of(low.section, low.block);
        let height = self.sections[high.section].blocks.get(high.block).map_or(0, |l| l.height);
        let bottom = self.top_of(high.section, high.block) + height as i32;
        cx.repaint_rect(Rect::new(0, top, self.width, (bottom - top).max(0) as u32));
    }

    fn extend_to(&mut self, cx: &mut Cx, x: i32, y: i32) {
        let before = self.focus;
        self.focus = self.at(x, y);
        if self.focus != before {
            self.repaint_between(cx, before, self.focus);
        }
    }

    fn step_active(&mut self, cx: &mut Cx, forward: bool) -> Handled {
        let list = self.control_list();
        if list.is_empty() {
            return Handled::No;
        }
        let next = match self.active {
            // The list may have shrunk since.
            Some(at) if forward => (at + 1).min(list.len() - 1),
            Some(at) => at.saturating_sub(1).min(list.len() - 1),
            // From nothing, start with what's in view.
            None => {
                let view = cx.view_rect();
                let shown = |c: &Control| {
                    let rect = self.rect_of(c);
                    view.is_none_or(|v| rect.y >= v.y && rect.y < v.y + v.h as i32)
                };
                let found = if forward {
                    list.iter().position(shown)
                } else {
                    list.iter().rposition(shown)
                };
                found.unwrap_or(if forward { 0 } else { list.len() - 1 })
            }
        };
        self.active = Some(next);
        let rect = self.rect_of(&list[next]);
        cx.scroll_to_show(rect);
        cx.repaint();
        Handled::Yes
    }

    fn select_all(&mut self, cx: &mut Cx) {
        let filled = |s: &Laidout| !s.blocks.is_empty();
        let (Some(first), Some(last)) = (self.sections.iter().position(filled), self.sections.iter().rposition(filled)) else {
            return;
        };
        let block = self.sections[last].blocks.len() - 1;
        self.anchor = Some(Pos { section: first, block: 0, byte: 0 });
        self.focus = Some(Pos {
            section: last,
            block,
            byte: self.sections[last].blocks[block].block.text.len(),
        });
        cx.repaint();
    }

    /// Copy buttons show on what the pointer is over, or what the keyboard has reached.
    fn copy_shows(&self, s: usize, b: usize) -> bool {
        self.hover == Some(s)
            || self.copied == Some((s, b))
            || self.active.and_then(|at| self.control_list().get(at).cloned()) == Some(Control::Copy(s, b))
    }

    fn repaint_section(&self, cx: &mut Cx, s: Option<usize>) {
        if let Some(section) = s.and_then(|s| self.sections.get(s)) {
            cx.repaint_rect(Rect::new(0, section.y as i32, self.width, section.height));
        }
    }

    fn paint_block(&self, cx: &mut PaintCx, s: usize, b: usize, laid: &Laid, top: i32) {
        let block = &laid.block;
        let width = self.width;
        let padding = self.padding;
        if block.rule {
            let shadow = cx.theme().shadow;
            cx.fill(Rect::new(padding as i32, top, width.saturating_sub(padding * 2), 1), shadow);
            return;
        }
        let Some(layout) = &laid.layout else { return };
        let rtl = layout.is_rtl();
        let scale = self.scale;
        let gutter = block.indent * INDENT + block.quote * QUOTE;
        if block.cell.is_some() {
            let line = cx.theme().shadow;
            let (x, w, h) = (laid.box_x, laid.box_width, laid.height);
            cx.fill(Rect::new(x, top, w, 1), line);
            cx.fill(Rect::new(x, top + h as i32 - 1, w, 1), line);
            cx.fill(Rect::new(x, top, 1, h), line);
            cx.fill(Rect::new(x + w as i32 - 1, top, 1, h), line);
        }
        if let Some(color) = block.background {
            let x = if rtl { padding } else { padding + gutter };
            cx.fill(Rect::new(x as i32, top, width.saturating_sub(padding * 2 + gutter), laid.height), color);
        }
        let shadow = cx.theme().shadow;
        for q in 0..block.quote {
            let inset = padding + q * QUOTE;
            let x = if rtl { width.saturating_sub(inset + 2) } else { inset };
            cx.fill(Rect::new(x as i32, top - block.above as i32, 2, laid.height + block.above), shadow);
        }
        let (x, y) = (laid.text_x, top + laid.text_y as i32);
        if let Some(marker) = &laid.marker {
            let wide = scale.logical(marker.width()) as i32;
            let at = if rtl { x + laid.room as i32 + 4 } else { x - wide - 4 };
            cx.text(marker, at, y, block.color.unwrap_or(cx.ink()));
        }
        if let Some(open) = block.row.as_ref().and_then(|r| r.open) {
            let at = if rtl { x + laid.room as i32 + 3 } else { x - CHEVRON as i32 + 2 };
            let line = scale.logical(layout.height_of(1)) as i32;
            let ink = cx.theme().disabled_ink;
            chevron(cx, at, y + line / 2, open, rtl, ink);
        }
        if let Some(canvas) = &laid.scaled {
            let (w, h) = (scale.logical(canvas.width()), scale.logical(canvas.height()));
            let at = self.picture_x(laid, w);
            cx.image(canvas, at, top + 1);
            // Its frame, which says so when it's selected.
            let selected = self.range_in(s, b, laid).is_some();
            let edge = if selected { cx.theme().selection } else { shadow };
            let thick = if selected { 2 } else { 1 };
            let (left, y) = (at - 1, top);
            cx.fill(Rect::new(left, y, w + 2, thick), edge);
            cx.fill(Rect::new(left, y + h as i32 + 2 - thick as i32, w + 2, thick), edge);
            cx.fill(Rect::new(left, y, thick, h + 2), edge);
            cx.fill(Rect::new(left + w as i32 + 2 - thick as i32, y, thick, h + 2), edge);
            return;
        }
        let lines = block.one_line.then_some(1);
        let shown = |r: &Bounds| !block.one_line || (r.y as u32) < layout.height_of(1);
        for (range, color) in &block.fills {
            for rect in layout.rects(range.clone()).iter().filter(|r| shown(r)) {
                cx.fill_physical(x, y, *rect, *color);
            }
        }
        let ink = block.color.unwrap_or(cx.ink());
        cx.rich_text(layout, x, y, ink, lines, None);
        if block.one_line
            && layout.lines() > 1
            && let Some(ellipsis) = &self.ellipsis
        {
            let reach = scale.logical(layout.width_of(1)) as i32;
            let wide = scale.logical(ellipsis.width()) as i32;
            let at = if rtl { x + laid.room as i32 - reach - wide } else { x + reach };
            cx.text(ellipsis, at, y, ink);
        }
        if let Some(range) = self.range_in(s, b, laid) {
            let focused = cx.focused();
            let (fill, over) = if focused {
                (cx.theme().selection, cx.theme().selection_ink)
            } else {
                (cx.theme().shadow, cx.theme().selection_ink)
            };
            for rect in layout.rects(range).iter().filter(|r| shown(r)) {
                cx.fill_physical(x, y, *rect, fill);
                cx.rich_text(layout, x, y, over, lines, Some(*rect));
            }
        }
        if block.copy.is_some() && self.copy_shows(s, b) {
            let rect = self.copy_rect(s, b);
            let label = if self.copied == Some((s, b)) { &self.copied_label } else { &self.copy_label };
            let face = cx.theme().face;
            cx.bevel(rect, face, false);
            if let Some(label) = label {
                let ink = cx.ink();
                cx.text(label, rect.x + BUTTON_PAD as i32, rect.y + 1, ink);
            }
        }
    }
}

const SECTION_GAP: u32 = 8;

/// A cell's box: its left edge and width. Neighbours share their border.
fn cell_box(cell: Cell, x: u32, width: u32, mirrored: bool) -> (i32, u32) {
    let columns = cell.columns.max(1);
    let column = cell.column.min(columns - 1);
    let column = if mirrored { columns - 1 - column } else { column };
    let edge = |at: u32| (width as u64 * at as u64 / columns as u64) as u32;
    let (left, right) = (edge(column), edge(column + 1));
    let shared = u32::from(column + 1 < columns);
    ((x + left) as i32, (right - left + shared).max(1))
}

/// `None` if the size is beyond what a surface can be; the text shows instead.
fn scaled_canvas(picture: &Picture, width: u32, height: u32) -> Option<Canvas> {
    let mut canvas = Canvas::new(width, height).ok()?;
    super::picture::scale_into(picture, width, height, canvas.pixels_mut());
    Some(canvas)
}

/// Keeps what was shaped for the blocks that didn't change and are where they were.
fn reuse(previous: Laidout, into: &mut Laidout) {
    for (laid, was) in into.blocks.iter_mut().zip(previous.blocks) {
        if was.block == laid.block {
            *laid = was;
        }
    }
}

/// A small triangle, pointing along the line or, open, down.
pub(super) fn chevron(cx: &mut PaintCx, x: i32, middle: i32, open: bool, rtl: bool, ink: u32) {
    // Nine across and five down open, five across and nine down shut, in a box nine square either way.
    let (top, wide, high) = if open { (middle - 2, 9, 5) } else { (middle - 4, 5, 9) };
    let room = Rect::new(x - 2, middle - 6, 13, 13);
    let art = cx.art(x, top, wide, high, room);
    for i in 0..5i32 {
        let rect = if open {
            Rect::new(i, i, (9 - i * 2) as u32, 1)
        } else if rtl {
            Rect::new(4 - i, i, 1, (9 - i * 2) as u32)
        } else {
            Rect::new(i, i, 1, (9 - i * 2) as u32)
        };
        cx.fill_art(art, rect, ink);
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Document {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.copy_label = None;
        self.copied_label = None;
        self.ellipsis = None;
        for laid in self.sections.iter_mut().flat_map(|section| section.blocks.iter_mut()) {
            laid.layout = None;
            laid.marker = None;
            laid.scaled = None;
        }
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let width = proposal.width.unwrap_or(self.width.max(160));
        self.lay_out(cx, width);
        Size {
            width,
            height: self.height,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        if size.width != self.width {
            self.lay_out(cx, size.width);
        }
    }
    fn laid_out(&mut self, cx: &mut Cx) {
        self.view_top = cx.view_rect().map_or(0, |view| view.y.max(0) as u32);
        self.go_to_target(cx);
    }
    fn paint(&self, cx: &mut PaintCx) {
        let list = self
            .active
            .filter(|_| cx.focused())
            .and_then(|at| self.control_list().get(at).map(|c| self.rect_of(c)));
        let width = self.width;
        for (s, section) in self.sections.iter().enumerate() {
            if !cx.visible(Rect::new(0, section.y as i32, width, section.height)) {
                continue;
            }
            for (b, laid) in section.blocks.iter().enumerate() {
                let top = (section.y + laid.y) as i32;
                // A quotation's bar reaches up into the space above.
                let area = Rect::new(0, top - laid.block.above as i32, width, laid.height + laid.block.above);
                if cx.visible(area) {
                    self.paint_block(cx, s, b, laid, top);
                }
            }
        }
        if let Some(rect) = list {
            cx.focus_ring(rect);
        }
    }
    fn cursor(&self) -> Cursor {
        self.pointer_shape
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { x, y, clicks } => {
                let control = self.control_at(x, y);
                let view_y = cx.view_rect().map_or(0, |v| y - v.y);
                self.press = Some(Press { x, y, control: control.clone(), view_y, x_now: x, moved: false });
                cx.capture_pointer();
                self.autoscrolling = false;
                let (before_a, before_f) = (self.anchor, self.focus);
                if !matches!(control, Some(Control::Copy(..))) {
                    match (clicks, self.block_at(x, y)) {
                        (2 | 3, Some((section, block, lx, ly))) => {
                            let layout = self.sections[section].blocks[block].layout.as_ref();
                            let range = layout.map(|l| {
                                if clicks == 2 {
                                    l.word_at(lx, ly.max(0))
                                } else {
                                    l.line_at(lx, ly.max(0))
                                }
                            });
                            if let Some(range) = range {
                                self.anchor = Some(Pos { section, block, byte: range.start });
                                self.focus = Some(Pos { section, block, byte: range.end });
                            }
                        }
                        _ => {
                            self.anchor = self.at(x, y);
                            self.focus = self.anchor;
                        }
                    }
                }
                self.repaint_between(cx, before_a, before_f);
                self.repaint_between(cx, self.anchor, self.focus);
                Handled::Yes
            }
            // The selection stays, for a menu to offer copying it.
            InputEvent::SecondaryPress { x, y } => {
                let id = cx.id();
                cx.emit(Event::ContextMenu { id, row: None, x, y });
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } => {
                let Some(press) = &mut self.press else {
                    self.pointer_shape = self.shape_at(x, y);
                    let over = self.block_at(x, y).map(|(s, ..)| s);
                    if over != self.hover {
                        self.repaint_section(cx, self.hover);
                        self.repaint_section(cx, over);
                        self.hover = over;
                    }
                    return Handled::Yes;
                };
                if !press.moved && (x - press.x).abs() + (y - press.y).abs() < DRAG {
                    return Handled::Yes;
                }
                press.moved = true;
                press.x_now = x;
                if matches!(press.control, Some(Control::Copy(..))) {
                    return Handled::Yes;
                }
                press.control = None;
                self.pointer_shape = Cursor::IBeam;
                let view = cx.view_rect();
                if let Some(view) = view {
                    press.view_y = y - view.y;
                    let outside = y < view.y || y >= view.y + view.h as i32;
                    if outside && !self.autoscrolling {
                        cx.set_timer(AUTOSCROLL_EVERY);
                    } else if !outside && self.autoscrolling {
                        cx.cancel_timer();
                    }
                    self.autoscrolling = outside;
                }
                self.extend_to(cx, x, y);
                Handled::Yes
            }
            InputEvent::PointerCancel => {
                self.press = None;
                self.autoscrolling = false;
                cx.cancel_timer();
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => {
                let Some(press) = self.press.take() else {
                    return Handled::No;
                };
                cx.release_pointer();
                if self.autoscrolling {
                    self.autoscrolling = false;
                    cx.cancel_timer();
                }
                if self.anchor == self.focus {
                    self.anchor = None;
                    self.focus = None;
                }
                if let Some(control) = press.control.filter(|_| !press.moved) {
                    self.activate(cx, &control);
                }
                Handled::Yes
            }
            InputEvent::Key { key, mods } => match key {
                Key::Down => self.step_active(cx, true),
                Key::Up => self.step_active(cx, false),
                // Held down, it activates once.
                Key::Enter if cx.key_repeat() => Handled::Yes,
                Key::Enter => {
                    let list = self.control_list();
                    match self.active.and_then(|at| list.get(at)) {
                        Some(control) => {
                            self.activate(cx, control);
                            Handled::Yes
                        }
                        None => Handled::No,
                    }
                }
                Key::Escape if self.anchor.is_some() => {
                    self.repaint_between(cx, self.anchor, self.focus);
                    self.anchor = None;
                    self.focus = None;
                    Handled::Yes
                }
                Key::Character(c) if mods.shortcut() => match c.to_ascii_lowercase() {
                    'a' => {
                        self.select_all(cx);
                        Handled::Yes
                    }
                    'c' if self.anchor.is_some() => {
                        let text = self.selected_text();
                        cx.set_clipboard(&text);
                        Handled::Yes
                    }
                    _ => Handled::No,
                },
                _ => Handled::No,
            },
            InputEvent::FocusIn | InputEvent::FocusOut => {
                self.repaint_between(cx, self.anchor, self.focus);
                if self.active.is_some() {
                    cx.repaint();
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn timer(&mut self, cx: &mut Cx) {
        if self.autoscrolling {
            let Some(press) = &self.press else {
                self.autoscrolling = false;
                return;
            };
            let (view_y, x) = (press.view_y, press.x_now);
            let step = if view_y < 0 { -AUTOSCROLL_STEP } else { AUTOSCROLL_STEP };
            cx.scroll_by(step);
            if let Some(view) = cx.view_rect() {
                self.extend_to(cx, x, view.y + step + view_y);
            }
            cx.set_timer(AUTOSCROLL_EVERY);
        } else if let Some((s, b)) = self.copied.take()
            && self.sections.get(s).is_some_and(|l| b < l.blocks.len())
        {
            cx.repaint_rect(self.copy_rect(s, b));
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn tooltip_at(&self, x: i32, y: i32) -> Option<(&str, Rect)> {
        let (s, b, ..) = self.block_at(x, y)?;
        let laid = &self.sections[s].blocks[b];
        let top = self.top_of(s, b);
        let tip = laid.block.tip.as_deref().filter(|_| y >= top && y < top + laid.height as i32)?;
        Some((tip, Rect::new(0, top, self.width, laid.height)))
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(at) = *action
            && let Some(control) = self.control_list().get(at).cloned()
        {
            self.activate(cx, &control);
        }
    }
    fn anchor_at(&self, y: u32) -> Option<Anchor> {
        let (s, b, _, ly) = self.block_at(0, y as i32)?;
        let section = &self.sections[s];
        let byte = section.blocks[b]
            .layout
            .as_ref()
            .map_or(0, |l| l.line_start_at(ly.max(0) as u32));
        Some(Anchor {
            section: section.id,
            block: b as u32,
            byte: byte as u32,
        })
    }
    fn anchor_y(&self, anchor: &Anchor) -> Option<u32> {
        let section = self.sections.iter().find(|s| s.id == anchor.section)?;
        let laid = section.blocks.get(anchor.block as usize)?;
        let line = laid
            .layout
            .as_ref()
            .map_or(0, |l| l.line_top(anchor.byte as usize));
        Some(section.y + laid.y + laid.text_y + self.scale.logical(line))
    }
    fn semantics(&self) -> Semantics {
        let mut value = String::new();
        for section in &self.sections {
            for laid in &section.blocks {
                // A row of a table is a line, its cells apart by tabs.
                if laid.block.cell.is_some_and(|c| c.column > 0) {
                    value.pop();
                    value.push('\t');
                }
                if !laid.block.marker.is_empty() {
                    value.push_str(&laid.block.marker);
                    value.push(' ');
                }
                value.push_str(&laid.block.text);
                value.push('\n');
            }
        }
        Semantics {
            role: Role::Document,
            name: String::new(),
            value,
            ..Semantics::default()
        }
    }
}
