//! Text with styles in it that the user edits, in blocks, optionally on a sheet of paper. The control
//! owns the caret, the selection and the drawing. The program owns the text: what the user does to it
//! arrives as edits, and the program answers with new blocks, so it can keep the text in any form.
use super::picture::{Picture, scale_into};
use crate::{
    Cursor, Cx, Event, Handled, InputEvent, Key, Mods, Msg, PaintCx, Preedit, Proposal, Rect, Role, Semantics,
    Size, TextInput, Widget,
};
use alloc::{
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};
use core::ops::Range;
use oscar_desktop::canvas::Canvas;
use oscar_text::{Align, Bounds, Caret, Family, RichLayout, Span, Style, TextLayout, clean};

#[path = "rich_editor_input.rs"]
mod input;
const PAD: u32 = 6;
const BLINK: u64 = 530_000_000;
/// How many times it turns on or off before staying on, about ten seconds with nothing happening, as
/// on other desktops. A window left alone with a caret in it then does no work.
const BLINKS: u32 = 19;
const SQUIGGLE: u32 = 0xd01818;
const GUIDE: u32 = 0xb4b4ae;
const BREAK: u32 = 0x8a8a84;
const TAB_TEXT: &str = "    ";
/// How much of a selected empty block shows, in logical pixels.
const EMPTY_SELECTION: u32 = 6;

/// A sheet of paper, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sheet {
    pub width: u32,
    pub height: u32,
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct RichColors {
    pub paper: u32,
    pub ink: u32,
    pub selection: u32,
    pub selection_ink: u32,
    pub caret: u32,
    /// In logical pixels.
    pub caret_width: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RichContent {
    Text {
        text: String,
        spans: Vec<Span>,
    },
    /// Counts as one byte. With no picture, a box of this size with the name in it.
    Picture {
        picture: Option<Rc<Picture>>,
        width: u32,
        height: u32,
        name: String,
    },
    /// A line across. Counts as one byte.
    Rule,
}
impl RichContent {
    fn len(&self) -> usize {
        match self {
            Self::Text { text, .. } => text.len(),
            _ => 1,
        }
    }
}

/// One paragraph, picture or line. Sizes and distances are in logical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichBlock {
    pub content: RichContent,
    pub family: Option<String>,
    pub mono: bool,
    pub size: u32,
    pub align: Align,
    pub indent: u32,
    /// Drawn before the text, in the indent, as a bullet or a number is.
    pub marker: Option<String>,
    pub above: u32,
    pub below: u32,
    /// A bar down the left side, as a quotation has.
    pub bar: bool,
    pub background: Option<u32>,
    /// A short line above the block, as over footnotes.
    pub rule_above: bool,
    /// Byte ranges with a red line under them.
    pub squiggles: Vec<Range<usize>>,
}
impl RichBlock {
    pub fn text(text: impl Into<String>, size: u32) -> Self {
        Self {
            content: RichContent::Text {
                text: text.into(),
                spans: Vec::new(),
            },
            family: None,
            mono: false,
            size,
            align: Align::Start,
            indent: 0,
            marker: None,
            above: 0,
            below: 0,
            bar: false,
            background: None,
            rule_above: false,
            squiggles: Vec::new(),
        }
    }
    /// Whether two blocks draw the same text in the same place, so a layout can be kept.
    fn same_layout(&self, other: &Self) -> bool {
        self.content == other.content
            && self.family == other.family
            && self.mono == other.mono
            && self.size == other.size
            && self.align == other.align
            && self.indent == other.indent
            && self.marker == other.marker
    }
}

/// A place in the blocks. In a picture or a line, byte 0 is before it and byte 1 after it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub block: usize,
    pub byte: usize,
}

/// What the user did to the text. `from` is at or before `to`, and both are places in the blocks as
/// the program last gave them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RichEdit {
    /// Replace this stretch with this text: typing, pasting and deleting.
    Replace {
        from: Place,
        to: Place,
        text: String,
    },
    /// Enter, or with `hard` Shift-Enter, over this stretch.
    Break { from: Place, to: Place, hard: bool },
}

struct Slot {
    block: RichBlock,
    layout: Option<RichLayout>,
    marker: Option<TextLayout>,
    name: Option<TextLayout>,
    image: Option<Canvas>,
    /// The width the layout was broken at, in physical pixels.
    laid: u32,
    y: u32,
    height: u32,
    /// Each line's top and bottom, logical.
    lines: Vec<(u32, u32)>,
}
impl Slot {
    fn new(block: RichBlock) -> Self {
        Self {
            block,
            layout: None,
            marker: None,
            name: None,
            image: None,
            laid: 0,
            y: 0,
            height: 0,
            lines: Vec::new(),
        }
    }
    fn len(&self) -> usize {
        self.block.content.len()
    }
    fn text(&self) -> Option<&str> {
        match &self.block.content {
            RichContent::Text { text, .. } => Some(text),
            _ => None,
        }
    }
    fn is_rtl(&self) -> bool {
        self.layout.as_ref().is_some_and(RichLayout::is_rtl)
    }
}

/// Editable styled text in blocks. Put it in a `Scroll`. Emits `Event::Changed` when the user edits,
/// for [`RichEditor::take_edits`]; `Event::Selected` when the caret moves; `Event::ContextMenu` for
/// the mouse's other button. Other keys, such as shortcuts, go on to the program.
pub struct RichEditor {
    label: Msg,
    name: String,
    slots: Vec<Slot>,
    anchor: Place,
    focus: Place,
    upstream: bool,
    /// How far along the line Up and Down keep to, in physical pixels from the control's corner.
    goal: Option<i32>,
    sheet: Option<Sheet>,
    colors: Option<RichColors>,
    edits: Vec<RichEdit>,
    /// Where text starts and how wide it is, in logical pixels from the control's corner.
    left: u32,
    text_width: u32,
    top: u32,
    bottom: u32,
    width: u32,
    height: u32,
    /// Where each page after the first starts, as heights in this control.
    breaks: Vec<u32>,
    caret_on: bool,
    /// How many more times it turns on or off.
    blinks: u32,
    selecting: bool,
    /// The pointer is beside the sheet of paper, with no text there.
    off_sheet: bool,
    scale: u32,
    highlight: Option<(usize, u32)>,
    /// What's being composed. It's drawn in the text at the start of the selection and isn't part of the blocks.
    composing: Option<Preedit>,
}
impl RichEditor {
    /// `label` names it for tests and assistive technology.
    pub fn new(label: Msg) -> Self {
        Self {
            label,
            name: String::new(),
            slots: Vec::new(),
            anchor: Place::default(),
            focus: Place::default(),
            upstream: false,
            goal: None,
            sheet: None,
            colors: None,
            edits: Vec::new(),
            left: PAD,
            text_width: 0,
            top: PAD,
            bottom: PAD,
            width: 0,
            height: 0,
            breaks: Vec::new(),
            caret_on: true,
            blinks: BLINKS,
            selecting: false,
            off_sheet: false,
            scale: 1,
            highlight: None,
            composing: None,
        }
    }
    /// Draws on a sheet of paper, with margins and the lines where pages would end.
    pub fn sheet(mut self, sheet: Sheet) -> Self {
        self.sheet = Some(sheet);
        self
    }
    /// Other colors than the theme's paper and ink.
    pub fn colors(mut self, colors: RichColors) -> Self {
        self.colors = Some(colors);
        self
    }
    /// Changes the sheet. Call through `Ui::update`.
    pub fn set_sheet(&mut self, sheet: Sheet) {
        self.sheet = Some(sheet);
    }
    /// Where the sheet's left edge is, from the control's corner.
    pub fn sheet_left(&self) -> i32 {
        self.sheet.map_or(0, |sheet| {
            (self.width.saturating_sub(sheet.width) / 2) as i32
        })
    }
    /// Replaces the text, keeping the layouts of blocks that didn't change, and keeping the selection
    /// where it is if it's still in the text. Call through `Ui::update`.
    pub fn set_blocks(&mut self, blocks: Vec<RichBlock>) {
        let same_start = self
            .slots
            .iter()
            .zip(&blocks)
            .take_while(|(slot, block)| slot.block.same_layout(block))
            .count();
        let mut blocks = blocks;
        let room = self.slots.len().min(blocks.len()) - same_start;
        let same_end = self.slots[same_start..]
            .iter()
            .rev()
            .zip(blocks[same_start..].iter().rev())
            .take(room)
            .take_while(|(slot, block)| slot.block.same_layout(block))
            .count();
        let old_end = self.slots.len() - same_end;
        let new_end = blocks.len() - same_end;
        let tail: Vec<RichBlock> = blocks.split_off(new_end);
        let middle: Vec<RichBlock> = blocks.split_off(same_start);
        for (slot, block) in self.slots.iter_mut().zip(blocks) {
            slot.block = block;
        }
        let mut kept = self.slots.split_off(old_end);
        self.slots.truncate(same_start);
        self.slots.extend(middle.into_iter().map(Slot::new));
        for (slot, block) in kept.iter_mut().zip(tail) {
            slot.block = block;
        }
        self.slots.append(&mut kept);
        self.anchor = self.clamped(self.anchor);
        self.focus = self.clamped(self.focus);
    }
    /// Updates a sheet only when its geometry changed. Use with `Ui::update_in_place`.
    pub fn set_sheet_in_place(&mut self, cx: &mut Cx, sheet: Sheet) {
        if self.sheet != Some(sheet) {
            self.sheet = Some(sheet);
            cx.relayout();
            cx.repaint();
        }
    }

    fn block_band(&self, cx: &mut Cx, index: usize) -> Rect {
        let slot = &self.slots[index];
        let scale = self.scale.max(1) as i32;
        let mut top = slot.y as i32 - slot.block.above as i32 - 4;
        let mut bottom = slot.y as i32 + slot.height as i32 + slot.block.below as i32;
        let mut extend = |y: i32, height: u32| {
            top = top.min(slot.y as i32 + y.div_euclid(scale));
            bottom = bottom.max(slot.y as i32 + (y + height as i32 + scale-1).div_euclid(scale));
        };
        if let Some(layout) = &slot.layout {
            cx.text_system().paint_rich(layout, 0, 0, None, |mark| match mark {
                oscar_text::Mark::Glyph { mask, .. } => extend(mask.y, mask.height),
                oscar_text::Mark::Line { bounds, .. } => extend(bounds.y, bounds.height),
            });
        }
        if let Some(marker) = &slot.marker {
            cx.text_system().paint(marker, 0, 0, |mask| extend(mask.y, mask.height));
        }
        Rect::new(0, top, self.width, (bottom-top).max(0) as u32)
    }

    /// Reuses block layouts and redraws changed blocks when their geometry stays put.
    /// Reflow, structural edits and composition retain a full redraw. Use with `Ui::update_in_place`.
    pub fn replace_blocks(&mut self, cx: &mut Cx, blocks: Vec<RichBlock>) {
        let local = self.width != 0 && blocks.len() == self.slots.len()
            && self.anchor == self.focus && self.composing.is_none();
        if !local {
            self.set_blocks(blocks);
            cx.relayout();
            cx.repaint();
            return;
        }
        let changed: Vec<usize> = self.slots.iter().zip(&blocks).enumerate()
            .filter_map(|(i, (slot, block))| (slot.block != *block).then_some(i)).collect();
        if changed.is_empty() { return; }
        if changed.iter().any(|i| !matches!((&self.slots[*i].block.content, &blocks[*i].content),
            (RichContent::Text { .. }, RichContent::Text { .. }))) {
            self.set_blocks(blocks);
            cx.relayout();
            cx.repaint();
            return;
        }
        let old_geometry: Vec<_> = self.slots.iter().map(|s| (s.y, s.height)).collect();
        let old_breaks = self.breaks.clone();
        let old_height = self.height;
        let mut bands: Vec<_> = changed.iter().map(|i| self.block_band(cx, *i)).collect();
        let old_caret = self.caret_rect();
        self.set_blocks(blocks);
        self.lay_out_at(cx, self.width);
        let stayed = self.height == old_height && self.breaks == old_breaks
            && self.slots.iter().zip(old_geometry).all(|(s, geometry)| (s.y, s.height) == geometry);
        if !stayed {
            cx.relayout();
            cx.repaint();
            return;
        }
        bands.extend(changed.iter().map(|i| self.block_band(cx, *i)));
        for band in bands { cx.repaint_rect(band); }
        if let Some(caret) = old_caret { cx.repaint_rect(caret); }
        if let Some(caret) = self.caret_rect() { cx.repaint_rect(caret); }
    }

    /// Moves the selection without invalidating the control's measured size.
    pub fn select_in_place(&mut self, cx: &mut Cx, anchor: Place, focus: Place) {
        let (from, to) = self.ordered();
        for i in from.block..=to.block.min(self.slots.len().saturating_sub(1)) {
            if i < self.slots.len() { let band = self.block_band(cx, i); cx.repaint_rect(band); }
        }
        self.set_selection(anchor, focus);
        let (from, to) = self.ordered();
        for i in from.block..=to.block.min(self.slots.len().saturating_sub(1)) {
            if i < self.slots.len() { let band = self.block_band(cx, i); cx.repaint_rect(band); }
        }
    }

    fn clamped(&self, place: Place) -> Place {
        let Some(last) = self.slots.len().checked_sub(1) else {
            return Place::default();
        };
        let block = place.block.min(last);
        let slot = &self.slots[block];
        let byte = place.byte.min(slot.len());
        let byte = slot.text().map_or(byte, |text| text.floor_char_boundary(byte));
        Place { block, byte }
    }
    /// Where the selection starts and where the caret is. They're the same when nothing's selected.
    pub fn selection(&self) -> (Place, Place) {
        (self.anchor, self.focus)
    }
    /// The selection in reading order.
    pub fn ordered(&self) -> (Place, Place) {
        (self.anchor.min(self.focus), self.anchor.max(self.focus))
    }
    /// Moves the caret or selection. Call through `Ui::update`.
    pub fn set_selection(&mut self, anchor: Place, focus: Place) {
        self.anchor = self.clamped(anchor);
        self.focus = self.clamped(focus);
        self.upstream = false;
        self.goal = None;
        self.caret_on = true;
    }
    /// What the user did since last asked.
    pub fn take_edits(&mut self) -> Vec<RichEdit> {
        core::mem::take(&mut self.edits)
    }
    /// The selected text, with a blank line between blocks. Pictures and lines add nothing.
    pub fn selected_text(&self) -> String {
        let (from, to) = self.ordered();
        let mut out = String::new();
        for (index, slot) in self.slots.iter().enumerate().take(to.block + 1).skip(from.block) {
            if index != from.block {
                out.push_str("\n\n");
            }
            if let Some(text) = slot.text() {
                let start = if index == from.block { from.byte } else { 0 };
                let end = if index == to.block { to.byte } else { text.len() };
                out.push_str(text.get(start..end).unwrap_or(""));
            }
        }
        out
    }
    /// Asks for what's copied, which arrives as an edit. Call through `Ui::update`.
    pub fn paste(&mut self, cx: &mut Cx) {
        if let Some(text) = cx.request_paste() {
            self.pasted(cx, &text);
        }
    }
    fn pasted(&mut self, cx: &mut Cx, text: &str) {
        if text.is_empty() {
            return;
        }
        let (from, to) = self.ordered();
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.edit(cx, RichEdit::Replace { from, to, text });
    }
    /// What's being composed, not yet part of the text.
    pub fn composing(&self) -> Option<&str> {
        self.composing.as_ref().map(|preedit| preedit.utf8.as_str())
    }
    /// How many pages the text takes.
    pub fn pages(&self) -> usize {
        self.breaks.len() + 1
    }
    /// Which page the caret is on, from 0.
    pub fn caret_page(&self) -> usize {
        let y = self.caret_rect().map_or(0, |r| r.y.max(0) as u32);
        self.breaks.iter().filter(|b| **b <= y).count()
    }
    /// Which line the caret is on, counting wrapped lines, from 0.
    pub fn caret_line(&self) -> usize {
        let Some(slot) = self.slots.get(self.focus.block) else {
            return 0;
        };
        let before: usize = self.slots[..self.focus.block].iter().map(|s| s.lines.len().max(1)).sum();
        let within = slot
            .layout
            .as_ref()
            .map_or(0, |l| l.caret_line(self.caret()));
        before + within
    }
    /// The place at a point in the control, as the mouse would pick.
    pub fn place_at(&self, x: i32, y: i32) -> Place {
        self.hit(x, y).0
    }
    /// The word around a place in a block, as a byte range, if there's one.
    pub fn word_at(&self, place: Place) -> Option<Range<usize>> {
        let text = self.slots.get(place.block)?.text()?;
        clean::words(text)
            .into_iter()
            .find(|w| w.start <= place.byte && place.byte <= w.end)
    }
    /// Where the caret is in the control, as a menu opened from the keyboard wants.
    pub fn caret_point(&self) -> (i32, i32) {
        self.caret_rect().map_or((0, 0), |r| (r.x, r.y + r.h as i32))
    }
    /// Marks one block's whole line with a color, as the current line. Call through `Ui::update`.
    pub fn set_highlight(&mut self, highlight: Option<(usize, u32)>) {
        self.highlight = highlight;
    }
    /// Brings the caret into view, once the blocks are laid out. Call through `Ui::update` after a
    /// frame, or after changing the blocks.
    pub fn reveal(&self, cx: &mut Cx) {
        if let Some(rect) = self.caret_rect() {
            cx.scroll_to_show(rect);
        }
    }

    /// Where the caret is in what's drawn, which has any composition in it.
    fn caret(&self) -> Caret {
        match &self.composing {
            Some(preedit) => Caret {
                byte: self.ordered().0.byte + preedit.cursor.unwrap_or(0) as usize,
                upstream: false,
            },
            None => Caret {
                byte: self.focus.byte,
                upstream: self.upstream,
            },
        }
    }
    /// Which block the caret is in.
    fn caret_block(&self) -> usize {
        if self.composing.is_some() {
            self.ordered().0.block
        } else {
            self.focus.block
        }
    }
    /// The composition is now this, or nothing. The block it's in lays out anew.
    fn set_composing(&mut self, cx: &mut Cx, preedit: Option<Preedit>) {
        self.composing = preedit;
        let block = self.ordered().0.block;
        if let Some(slot) = self.slots.get_mut(block) {
            slot.layout = None;
        }
        self.show_caret(cx);
        cx.relayout();
        cx.repaint();
    }
    /// Keeps what's being composed as typed text, when the input method hasn't said so itself.
    fn commit_composing(&mut self, cx: &mut Cx) {
        if let Some(preedit) = self.composing.clone() {
            self.set_composing(cx, None);
            let (from, to) = self.ordered();
            self.edit(cx, RichEdit::Replace { from, to, text: preedit.utf8 });
            cx.end_composition();
        }
    }
    /// Where a block's text starts. Its indent is on the side it reads from.
    fn text_x(&self, slot: &Slot) -> i32 {
        (self.left + if slot.is_rtl() { 0 } else { slot.block.indent }) as i32
    }
    /// Where the caret is drawn, in logical pixels in the control.
    fn caret_rect(&self) -> Option<Rect> {
        let slot = self.slots.get(self.caret_block())?;
        let x = self.text_x(slot);
        match &slot.layout {
            Some(layout) => {
                let scale = self.scale.max(1);
                let bounds = layout.caret_bounds(self.caret());
                Some(Rect::new(
                    x + bounds.x.div_euclid(scale as i32),
                    slot.y as i32 + bounds.y.div_euclid(scale as i32),
                    bounds.width.div_ceil(scale).max(1),
                    bounds.height.div_ceil(scale).max(1),
                ))
            }
            None => {
                let at = if self.focus.byte == 0 {
                    0
                } else {
                    slot.block_width() as i32
                };
                Some(Rect::new(x + at, slot.y as i32, 1, slot.height.max(1)))
            }
        }
    }
    fn hit(&self, x: i32, y: i32) -> (Place, bool) {
        let Some(last) = self.slots.len().checked_sub(1) else {
            return (Place::default(), false);
        };
        let block = self
            .slots
            .iter()
            .position(|slot| y < (slot.y + slot.height + slot.block.below) as i32)
            .unwrap_or(last);
        let slot = &self.slots[block];
        let (tx, ty) = (x - self.text_x(slot), y - slot.y as i32);
        match &slot.layout {
            Some(layout) => {
                let scale = self.scale.max(1) as i32;
                let caret = layout.caret_at(tx * scale, ty * scale);
                let byte = caret.byte.min(slot.len());
                (Place { block, byte }, caret.upstream)
            }
            None => {
                let byte = usize::from(tx > slot.block_width() as i32 / 2);
                (Place { block, byte }, false)
            }
        }
    }

    fn lay_out_at(&mut self, cx: &mut Cx, width: u32) {
        self.width = width;
        match self.sheet {
            Some(sheet) => {
                self.left = (width.saturating_sub(sheet.width) / 2) + sheet.left;
                self.text_width = sheet.width.saturating_sub(sheet.left + sheet.right);
                (self.top, self.bottom) = (sheet.top, sheet.bottom);
            }
            None => {
                self.left = PAD;
                self.text_width = width.saturating_sub(PAD * 2);
                (self.top, self.bottom) = (PAD, PAD);
            }
        }
        self.scale = cx.scale();
        self.lay_out(cx);
    }

    fn lay_out(&mut self, cx: &mut Cx) {
        let scale = cx.scale();
        let (language, shape) = (cx.intl().language().to_string(), self.text_width);
        let composed = self.ordered().0;
        let mut y = self.top;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let width = shape.saturating_sub(slot.block.indent);
            let physical = width.saturating_mul(scale);
            y += slot.block.above;
            match &slot.block.content {
                RichContent::Text { text, spans } => {
                    let style = Style {
                        size: slot.block.size.saturating_mul(scale),
                        family: if slot.block.mono { Family::Mono } else { Family::Sans },
                        locale: Some(&language),
                        align: slot.block.align,
                        ..Style::default()
                    };
                    match &mut slot.layout {
                        Some(layout) if slot.laid == physical => {
                            let _ = layout;
                        }
                        Some(layout) => layout.rewrap(Some(physical)),
                        None => {
                            // What's being composed takes its place in the text, in the style around it.
                            let preedit = self.composing.as_ref().filter(|_| index == composed.block);
                            let spliced = preedit.map(|preedit| {
                                let at = composed.byte.min(text.len());
                                alloc::format!("{}{}{}", &text[..at], preedit.utf8, &text[at..])
                            });
                            let moved = preedit.map_or(0, |preedit| preedit.utf8.len());
                            // An empty paragraph is as tall as a line of its font.
                            let shown = match &spliced {
                                Some(spliced) => spliced.as_str(),
                                None if text.is_empty() => " ",
                                None => text.as_str(),
                            };
                            // The block's font comes first, so that the spans' own win.
                            let base = slot.block.family.clone().map(|family| Span {
                                range: 0..shown.len(),
                                family: Some(family),
                                ..Span::default()
                            });
                            let scaled: Vec<Span> = base
                                .into_iter()
                                .chain(spans.iter().map(|span| Span {
                                    size: span.size.map(|s| s.saturating_mul(scale)),
                                    range: if preedit.is_none() {
                                        span.range.clone()
                                    } else if span.range.start >= composed.byte {
                                        span.range.start + moved..span.range.end + moved
                                    } else if span.range.end >= composed.byte {
                                        span.range.start..span.range.end + moved
                                    } else {
                                        span.range.clone()
                                    },
                                    ..span.clone()
                                }))
                                .collect();
                            slot.layout = Some(cx.shared.text.layout_rich(shown, &style, &scaled, Some(physical)));
                        }
                    }
                    slot.laid = physical;
                    if let Some(marker) = &slot.block.marker
                        && slot.marker.is_none()
                    {
                        slot.marker = Some(cx.shared.text.layout(marker, &style, None));
                    }
                    let layout = slot.layout.as_ref().unwrap();
                    slot.height = layout.height().div_ceil(scale);
                    slot.lines = layout
                        .line_extents()
                        .into_iter()
                        .map(|(top, bottom)| (top / scale, bottom.div_ceil(scale)))
                        .collect();
                }
                RichContent::Picture {
                    picture,
                    width: wanted,
                    height: tall,
                    name,
                } => {
                    let (shown_w, shown_h) = super::fit(*wanted, *tall, width.max(1), u32::MAX);
                    slot.height = shown_h;
                    slot.lines = alloc::vec![(0, shown_h)];
                    if slot.laid != physical {
                        slot.laid = physical;
                        slot.image = picture.as_ref().and_then(|picture| {
                            let (w, h) = (shown_w * scale, shown_h * scale);
                            let mut canvas = Canvas::new(w, h).ok()?;
                            scale_into(picture, w, h, canvas.pixels_mut());
                            Some(canvas)
                        });
                        if slot.image.is_none() {
                            let style = Style {
                                size: cx.shared.theme.text_size.saturating_mul(scale),
                                locale: Some(&language),
                                ..Style::default()
                            };
                            slot.name = Some(cx.shared.text.layout(name, &style, Some(physical)));
                        }
                    }
                }
                RichContent::Rule => {
                    slot.height = 9;
                    slot.lines = alloc::vec![(0, 9)];
                    slot.laid = physical;
                }
            }
            slot.y = y;
            y += slot.height + slot.block.below;
        }
        self.height = y + self.bottom;
        self.breaks.clear();
        if let Some(sheet) = self.sheet {
            let page = sheet.height.saturating_sub(sheet.top + sheet.bottom).max(1);
            let mut page_top = self.top;
            for slot in &self.slots {
                for (top, bottom) in &slot.lines {
                    let (top, bottom) = (slot.y + top, slot.y + bottom);
                    if bottom - page_top.min(bottom) > page && top > page_top {
                        self.breaks.push(top);
                        page_top = top;
                    }
                }
            }
            self.height = self.height.max(sheet.height);
        }
    }

    fn edit(&mut self, cx: &mut Cx, edit: RichEdit) {
        self.edits.push(edit);
        self.goal = None;
        self.show_caret(cx);
        let id = cx.id();
        cx.emit(Event::Changed(id));
    }
    /// Shows the caret, and starts blinking it again.
    fn show_caret(&mut self, cx: &mut Cx) {
        self.caret_on = true;
        self.blinks = BLINKS;
        cx.set_timer(BLINK);
    }
    /// The caret moved: shows it and tells the program.
    fn moved(&mut self, cx: &mut Cx) {
        self.show_caret(cx);
        self.reveal(cx);
        let id = cx.id();
        cx.emit(Event::Selected(id));
        cx.repaint();
    }
    fn go(&mut self, cx: &mut Cx, place: Place, upstream: bool, extend: bool) {
        self.focus = place;
        self.upstream = upstream;
        if !extend {
            self.anchor = place;
        }
        self.moved(cx);
    }
    fn block_end(&self, block: usize) -> Place {
        Place {
            block,
            byte: self.slots.get(block).map_or(0, Slot::len),
        }
    }
    fn horizontal(&mut self, cx: &mut Cx, right: bool, word: bool, extend: bool) {
        self.goal = None;
        // Without Shift, an arrow lands at that end of the selection.
        if !extend && self.anchor != self.focus {
            let (from, to) = self.ordered();
            let place = if right { to } else { from };
            self.go(cx, place, false, false);
            return;
        }
        let block = self.focus.block;
        let Some(slot) = self.slots.get(block) else {
            return;
        };
        let caret = self.caret();
        let next = slot.layout.as_ref().map(|layout| match (right, word) {
            (true, false) => layout.caret_right(caret),
            (false, false) => layout.caret_left(caret),
            (true, true) => layout.caret_word_right(caret),
            (false, true) => layout.caret_word_left(caret),
        });
        let len = slot.len();
        let moved = match next {
            Some(next) if next.byte.min(len) != caret.byte || (next.upstream != caret.upstream && len != 0) => {
                Some((next.byte.min(len), next.upstream))
            }
            Some(_) => None,
            None => match (right, caret.byte) {
                (true, 0) => Some((1, false)),
                (false, 1) => Some((0, false)),
                _ => None,
            },
        };
        match moved {
            Some((byte, upstream)) => self.go(cx, Place { block, byte }, upstream, extend),
            None if right && block + 1 < self.slots.len() => {
                self.go(cx, Place { block: block + 1, byte: 0 }, false, extend);
            }
            None if !right && block > 0 => {
                let place = self.block_end(block - 1);
                self.go(cx, place, false, extend);
            }
            None => {
                if !extend {
                    self.go(cx, self.focus, false, false);
                }
            }
        }
    }
    fn vertical(&mut self, cx: &mut Cx, down: bool, extend: bool) {
        let block = self.focus.block;
        let Some(slot) = self.slots.get(block) else {
            return;
        };
        let scale = cx.scale() as i32;
        let goal = self.goal.unwrap_or_else(|| {
            let x = slot.layout.as_ref().map_or(0, |l| l.caret_bounds(self.caret()).x);
            self.text_x(slot) * scale + x
        });
        let line = slot.layout.as_ref().map_or(0, |l| l.caret_line(self.caret()));
        let lines = slot.lines.len().max(1);
        let (target, line) = if down && line + 1 < lines {
            (block, Some(line + 1))
        } else if !down && line > 0 {
            (block, Some(line - 1))
        } else if down && block + 1 < self.slots.len() {
            (block + 1, Some(0))
        } else if !down && block > 0 {
            (block - 1, Some(self.slots[block - 1].lines.len().saturating_sub(1)))
        } else {
            (block, None)
        };
        let place = match line {
            None if down => (self.block_end(block), false),
            None => (Place { block, byte: 0 }, false),
            Some(line) => {
                let slot = &self.slots[target];
                match &slot.layout {
                    Some(layout) => {
                        let caret = layout.caret_on_line(line, goal - self.text_x(slot) * scale);
                        (
                            Place {
                                block: target,
                                byte: caret.byte.min(slot.len()),
                            },
                            caret.upstream,
                        )
                    }
                    None => (Place { block: target, byte: 0 }, false),
                }
            }
        };
        self.go(cx, place.0, place.1, extend);
        self.goal = Some(goal);
    }
    fn line_edge(&mut self, cx: &mut Cx, end: bool, extend: bool) {
        self.goal = None;
        let block = self.focus.block;
        let Some(slot) = self.slots.get(block) else {
            return;
        };
        let (byte, upstream) = match &slot.layout {
            Some(layout) => {
                let caret = if end {
                    layout.caret_line_end(self.caret())
                } else {
                    layout.caret_line_start(self.caret())
                };
                (caret.byte.min(slot.len()), caret.upstream)
            }
            None => (usize::from(end), false),
        };
        self.go(cx, Place { block, byte }, upstream, extend);
    }
    fn document_edge(&mut self, cx: &mut Cx, end: bool, extend: bool) {
        self.goal = None;
        let place = if end {
            self.block_end(self.slots.len().saturating_sub(1))
        } else {
            Place::default()
        };
        self.go(cx, place, false, extend);
    }
    fn page(&mut self, cx: &mut Cx, down: bool, extend: bool) {
        let Some(rect) = self.caret_rect() else {
            return;
        };
        let view = cx.view_rect().map_or(400, |v| v.h as i32);
        let y = rect.y + if down { view } else { -view };
        let (place, upstream) = self.hit(rect.x, y);
        self.go(cx, place, upstream, extend);
    }
    fn delete(&mut self, cx: &mut Cx, forward: bool, word: bool) {
        let (from, to) = self.ordered();
        if from != to {
            self.edit(cx, RichEdit::Replace { from, to, text: String::new() });
            return;
        }
        let Place { block, byte } = from;
        let Some(slot) = self.slots.get(block) else {
            return;
        };
        let len = slot.len();
        let (from, to) = if forward && byte == len {
            if block + 1 == self.slots.len() {
                return;
            }
            let next = Place { block: block + 1, byte: 0 };
            // A picture or a line goes whole.
            let to = if self.slots[block + 1].text().is_none() {
                Place { block: block + 1, byte: 1 }
            } else {
                next
            };
            (if to.byte == 1 { next } else { from }, to)
        } else if !forward && byte == 0 {
            if block == 0 {
                return;
            }
            let previous = self.block_end(block - 1);
            let start = if self.slots[block - 1].text().is_none() {
                Place { block: block - 1, byte: 0 }
            } else {
                previous
            };
            (start, if start.byte == 0 && previous.byte == 1 { previous } else { from })
        } else if let Some(text) = slot.text() {
            let caret = self.caret();
            let other = match (&slot.layout, forward, word) {
                (Some(layout), true, true) => layout.caret_word_right(caret).byte.min(len),
                (Some(layout), false, true) => layout.caret_word_left(caret).byte.min(len),
                (_, true, _) => clean::next_grapheme(text, byte),
                (_, false, _) => clean::snap_to_grapheme(text, byte - 1),
            };
            let other = Place { block, byte: other };
            (from.min(other), from.max(other))
        } else {
            (Place { block, byte: 0 }, Place { block, byte: 1 })
        };
        self.edit(cx, RichEdit::Replace { from, to, text: String::new() });
    }
    fn key(&mut self, cx: &mut Cx, key: Key, mods: Mods) -> Handled {
        // Alt with these is the program's, as Back and Forward are in a browser. Ctrl moves by words.
        if mods.has(Mods::ALT) && matches!(key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End) {
            return Handled::No;
        }
        let extend = mods.has(Mods::SHIFT);
        let word = mods.has(Mods::CTRL);
        let word_delete = word || mods.has(Mods::ALT);
        let command = mods.has(Mods::SUPER);
        match key {
            Key::Left if command => self.line_edge(cx, false, extend),
            Key::Right if command => self.line_edge(cx, true, extend),
            Key::Up if command => self.document_edge(cx, false, extend),
            Key::Down if command => self.document_edge(cx, true, extend),
            Key::Left => self.horizontal(cx, false, word, extend),
            Key::Right => self.horizontal(cx, true, word, extend),
            Key::Up => self.vertical(cx, false, extend),
            Key::Down => self.vertical(cx, true, extend),
            Key::Home if word => self.document_edge(cx, false, extend),
            Key::End if word => self.document_edge(cx, true, extend),
            Key::Home => self.line_edge(cx, false, extend),
            Key::End => self.line_edge(cx, true, extend),
            // With Ctrl it's the program's, as going between tabs is.
            Key::PageUp if !word => self.page(cx, false, extend),
            Key::PageDown if !word => self.page(cx, true, extend),
            Key::Backspace => self.delete(cx, false, word_delete),
            Key::Delete => self.delete(cx, true, word_delete),
            Key::Enter => {
                let (from, to) = self.ordered();
                self.edit(cx, RichEdit::Break { from, to, hard: extend });
            }
            Key::Tab => {
                let (from, to) = self.ordered();
                let text = String::from(TAB_TEXT);
                self.edit(cx, RichEdit::Replace { from, to, text });
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }
    fn paint_sheet(&self, cx: &mut PaintCx, sheet: Sheet, paper: u32) {
        let (w, h) = (cx.width(), cx.height());
        let theme = *cx.theme();
        cx.fill(Rect::new(0, 0, w, h), theme.panel);
        let x = self.sheet_left();
        cx.fill(Rect::new(x, 0, sheet.width, h), paper);
        cx.fill(Rect::new(x - 1, 0, 1, h), theme.shadow);
        cx.fill(Rect::new(x + sheet.width as i32, 0, 1, h), theme.shadow);
        cx.fill(Rect::new(x + sheet.width as i32 + 1, 0, 1, h), theme.shadow);
        let heights = cx.visible_heights();
        let (left, right) = (
            x + sheet.left as i32 - 1,
            x + sheet.width as i32 - sheet.right as i32,
        );
        for y in (heights.start.max(0) & !3..heights.end.min(h as i32)).step_by(4) {
            cx.fill(Rect::new(left, y, 1, 1), GUIDE);
            cx.fill(Rect::new(right, y, 1, 1), GUIDE);
        }
        for top in &self.breaks {
            let y = *top as i32 - 1;
            if y >= heights.start && y < heights.end {
                for dash in (0..sheet.width as i32).step_by(8) {
                    cx.fill(Rect::new(x + dash, y, 4, 1), BREAK);
                }
            }
        }
    }
}
impl Slot {
    fn block_width(&self) -> u32 {
        match &self.block.content {
            RichContent::Picture { width, .. } => *width,
            _ => 0,
        }
    }
}
impl Widget for RichEditor {
    fn edit_text_input(
        &mut self,
        cx: &mut Cx,
        command: &oscar_desktop::input::EditCommand,
    ) -> Handled {
        self.input_command(cx, command)
    }
    fn text_snapshot(&self) -> Option<oscar_desktop::input::TextState> {
        Some(self.input_snapshot())
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        let width = proposal
            .width
            .unwrap_or_else(|| self.sheet.map_or(400, |sheet| sheet.width));
        self.lay_out_at(cx, width);
        Size {
            width,
            height: self.height,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // Its measure at this width may be one kept from before, which leaves the lines as they were.
        if size.width != self.width {
            self.lay_out_at(cx, size.width);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let theme = *cx.theme();
        let colors = self.colors.unwrap_or(RichColors {
            paper: theme.paper,
            ink: theme.ink,
            selection: theme.selection,
            selection_ink: theme.selection_ink,
            caret: theme.caret,
            caret_width: 1,
        });
        match self.sheet {
            Some(sheet) => self.paint_sheet(cx, sheet, colors.paper),
            None => cx.fill(Rect::new(0, 0, w, h), colors.paper),
        }
        let focused = cx.focused();
        let selection = if focused { colors.selection } else { theme.shadow };
        let (from, to) = self.ordered();
        // What's being composed takes the selection's place for now.
        let (shown_from, shown_to) = if self.composing.is_some() { (from, from) } else { (from, to) };
        let scale = cx.scale();
        for (index, slot) in self.slots.iter().enumerate() {
            let tall = slot.height + slot.block.above + slot.block.below;
            let area = Rect::new(0, slot.y as i32 - slot.block.above as i32, w, tall);
            if !cx.visible(area) {
                continue;
            }
            let (x, y) = (self.text_x(slot), slot.y as i32);
            if let Some((_, color)) = self.highlight.filter(|(line, _)| *line == index) {
                cx.fill(Rect::new(0, y, w, slot.height), color);
            }
            if let Some(color) = slot.block.background {
                let width = self.text_width.saturating_sub(slot.block.indent);
                cx.fill(Rect::new(x - 2, y, width + 4, slot.height), color);
            }
            // Where the text's far edge is, for what goes outside it in a block that reads right to left.
            let far = x + self.text_width.saturating_sub(slot.block.indent) as i32;
            if slot.block.bar {
                let bar_x = if slot.is_rtl() { far + 8 } else { x - 10 };
                cx.fill(Rect::new(bar_x, y, 2, slot.height), theme.shadow);
            }
            if slot.block.rule_above {
                let rule_x = if slot.is_rtl() { far - 96 } else { x };
                cx.fill(Rect::new(rule_x, y - 4, 96, 1), colors.ink);
            }
            let selected = (index >= shown_from.block && index <= shown_to.block && shown_from != shown_to).then(|| {
                let start = if index == from.block { from.byte } else { 0 };
                let end = if index == to.block { to.byte } else { slot.len() };
                start..end
            });
            match &slot.block.content {
                RichContent::Text { .. } => {
                    let Some(layout) = &slot.layout else {
                        continue;
                    };
                    let rects: Vec<Bounds> = selected
                        .as_ref()
                        .filter(|range| !range.is_empty())
                        .map_or(Vec::new(), |range| layout.rects(range.clone()));
                    if rects.is_empty() && selected.is_some() && index < to.block {
                        cx.fill(Rect::new(x, y, EMPTY_SELECTION, slot.height), selection);
                    }
                    for rect in &rects {
                        cx.fill_physical(x, y, *rect, selection);
                    }
                    if let Some(marker) = &slot.marker {
                        let width = marker.width().div_ceil(scale) as i32;
                        let marker_x = if slot.is_rtl() { far + 6 } else { x - width - 6 };
                        cx.text(marker, marker_x, y, colors.ink);
                    }
                    cx.rich_text(layout, x, y, colors.ink, None, None);
                    for rect in &rects {
                        cx.rich_text(layout, x, y, colors.selection_ink, None, Some(*rect));
                    }
                    for range in &slot.block.squiggles {
                        for rect in layout.rects(range.clone()) {
                            squiggle(cx, x, y, rect);
                        }
                    }
                    // Each piece of a composition gets a line under it, a gap from the next, and the one worked on a
                    // thicker line.
                    if let Some(preedit) = self.composing.as_ref().filter(|_| index == from.block) {
                        let mut at = from.byte;
                        for segment in &preedit.segments {
                            let end = at + segment.len as usize;
                            let thick = scale * if segment.emphasis { 2 } else { 1 };
                            for rect in layout.rects(at..end) {
                                let line = Bounds {
                                    y: rect.y + rect.height as i32 - thick as i32,
                                    width: rect.width.saturating_sub(scale),
                                    height: thick,
                                    ..rect
                                };
                                cx.fill_physical(x, y, line, colors.ink);
                            }
                            at = end;
                        }
                    }
                }
                RichContent::Picture { width, .. } => {
                    match &slot.image {
                        Some(image) => cx.image(image, x, y),
                        None => {
                            cx.bevel(Rect::new(x, y, *width, slot.height), theme.face, true);
                            if let Some(name) = &slot.name {
                                cx.text(name, x + 4, y + 4, colors.ink);
                            }
                        }
                    }
                    if selected.is_some_and(|range| !range.is_empty()) {
                        let frame = Rect::new(x, y, slot.block_width(), slot.height);
                        cx.focus_ring(frame);
                    }
                }
                RichContent::Rule => {
                    if selected.is_some_and(|range| !range.is_empty()) {
                        cx.fill(Rect::new(x, y, self.text_width, slot.height), selection);
                    }
                    cx.fill(Rect::new(x, y + 4, self.text_width, 1), colors.ink);
                }
            }
        }
        let caret_shows = match &self.composing {
            Some(preedit) => preedit.cursor.is_some(),
            None => from == to,
        };
        if focused && self.caret_on && caret_shows {
            let slot = self.slots.get(self.caret_block());
            match slot.and_then(|slot| slot.layout.as_ref().map(|layout| (slot, layout))) {
                Some((slot, layout)) => {
                    let bounds = layout.caret_bounds(self.caret());
                    let bar = Bounds {
                        width: colors.caret_width * scale,
                        ..bounds
                    };
                    cx.fill_physical(self.text_x(slot), slot.y as i32, bar, colors.caret);
                }
                None => {
                    if let Some(rect) = self.caret_rect() {
                        cx.fill(
                            Rect::new(rect.x, rect.y, colors.caret_width, rect.h),
                            colors.caret,
                        );
                    }
                }
            }
        }
    }
    fn cursor(&self) -> Cursor {
        if self.selecting || !self.off_sheet {
            Cursor::IBeam
        } else {
            Cursor::Arrow
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        if let InputEvent::PointerMove { x, .. } = *event {
            let left = self.sheet_left();
            self.off_sheet = self.sheet.is_some_and(|sheet| x < left || x >= left + sheet.width as i32);
        }
        match *event {
            // A press ends what's being composed, which has the program change the text under it.
            InputEvent::PointerDown { .. } if self.composing.is_some() => {
                self.commit_composing(cx);
                Handled::Yes
            }
            InputEvent::PointerDown { x, y, clicks } => {
                let (place, upstream) = self.hit(x, y);
                self.goal = None;
                let range = match clicks {
                    2 => self.word_at(place).map(|word| (word.start, word.end)),
                    3 => Some((0, self.slots.get(place.block).map_or(0, Slot::len))),
                    _ => None,
                };
                match range {
                    Some((start, end)) => {
                        self.anchor = Place { block: place.block, byte: start };
                        self.focus = Place { block: place.block, byte: end };
                        self.upstream = false;
                    }
                    None => {
                        self.anchor = place;
                        self.focus = place;
                        self.upstream = upstream;
                    }
                }
                self.selecting = clicks == 1;
                cx.capture_pointer();
                self.moved(cx);
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } if self.selecting => {
                let (place, upstream) = self.hit(x, y);
                if place != self.focus {
                    self.go(cx, place, upstream, true);
                }
                Handled::Yes
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel => {
                self.selecting = false;
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::SecondaryPress { x, y } => {
                let (place, upstream) = self.hit(x, y);
                let (from, to) = self.ordered();
                if !(from <= place && place <= to && from != to) {
                    self.anchor = place;
                    self.focus = place;
                    self.upstream = upstream;
                    self.moved(cx);
                }
                let id = cx.id();
                cx.emit(Event::ContextMenu { id, row: None, x, y });
                Handled::Yes
            }
            InputEvent::TextEdit(command) => self.input_command(cx, command),
            InputEvent::Text(text) => {
                if self.composing.is_some() {
                    self.set_composing(cx, None);
                }
                let (from, to) = self.ordered();
                let text = String::from(text);
                self.edit(cx, RichEdit::Replace { from, to, text });
                Handled::Yes
            }
            InputEvent::Preedit(preedit) => {
                let preedit = (!preedit.utf8.is_empty()).then(|| preedit.clone());
                self.set_composing(cx, preedit);
                Handled::Yes
            }
            InputEvent::EndComposition => {
                self.commit_composing(cx);
                Handled::Yes
            }
            InputEvent::Paste(text) => {
                self.pasted(cx, text);
                Handled::Yes
            }
            InputEvent::Key { key, mods } => self.key(cx, key, mods),
            InputEvent::FocusIn => {
                self.show_caret(cx);
                cx.repaint();
                Handled::Yes
            }
            InputEvent::FocusOut => {
                self.commit_composing(cx);
                cx.cancel_timer();
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn text_input(&self) -> Option<TextInput> {
        Some(TextInput {
            caret: self.caret_rect().unwrap_or_default(),
            ..TextInput::default()
        })
    }
    fn wants_tab(&self) -> bool {
        true
    }
    fn timer(&mut self, cx: &mut Cx) {
        if cx.is_focused() && cx.window_focused() {
            self.blinks = self.blinks.saturating_sub(1);
            self.caret_on = self.blinks == 0 || !self.caret_on;
            if self.blinks != 0 {
                cx.set_timer(BLINK);
            }
            if let Some(rect) = self.caret_rect() {
                let width = self.colors.map_or(1, |c| c.caret_width);
                cx.repaint_rect(Rect::new(rect.x - 1, rect.y, width + 2, rect.h));
            }
        }
    }
    fn semantics(&self) -> Semantics {
        let mut value = String::new();
        for (index, slot) in self.slots.iter().enumerate() {
            if index != 0 {
                value.push('\n');
            }
            value.push_str(slot.text().unwrap_or(""));
        }
        Semantics {
            role: Role::TextField,
            name: self.name.clone(),
            value,
            ..Semantics::default()
        }
    }
}

/// A wavy line along the bottom of a rectangle given as text geometry is.
fn squiggle(cx: &mut PaintCx, x: i32, y: i32, rect: Bounds) {
    let bottom = rect.y + rect.height as i32 - 2;
    let mut at = rect.x;
    let mut up = false;
    while at < rect.x + rect.width as i32 {
        let dot = Bounds {
            x: at,
            y: bottom + i32::from(up),
            width: 2,
            height: 1,
        };
        cx.fill_physical(x, y, dot, SQUIGGLE);
        at += 2;
        up = !up;
    }
}
