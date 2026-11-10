//! Editable text. Caret movement is visual, deletion logical, and every position a grapheme
//! boundary, all from Parley's editor, which this keeps out of the toolkit's sight.
use crate::{Direction, GlyphMask, Style, TextSystem, alignment};
use alloc::{string::String, vec::Vec};
use parley::{
    Affinity, BaseDirection, Cursor, PlainEditor, PlainEditorDriver, Selection, StyleProperty,
    fontique::Language,
};

/// A rectangle in layout coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditOp<'a> {
    Insert(&'a str),
    Backspace,
    Delete,
    BackspaceWord,
    DeleteWord,
    Left {
        extend: bool,
    },
    Right {
        extend: bool,
    },
    WordLeft {
        extend: bool,
    },
    WordRight {
        extend: bool,
    },
    Up {
        extend: bool,
    },
    Down {
        extend: bool,
    },
    LineStart {
        extend: bool,
    },
    LineEnd {
        extend: bool,
    },
    TextStart {
        extend: bool,
    },
    TextEnd {
        extend: bool,
    },
    SelectAll,
    /// Put the caret at a point, or extend the selection to it.
    PointTo {
        x: f32,
        y: f32,
        extend: bool,
    },
    SelectWordAt {
        x: f32,
        y: f32,
    },
    SelectLineAt {
        x: f32,
        y: f32,
    },
    /// Replace the composition with this text, with the caret at this byte range within it.
    Compose {
        text: &'a str,
        cursor: Option<(usize, usize)>,
    },
    /// Remove the composition.
    CancelCompose,
    /// Keep the composition as ordinary text.
    FinishCompose,
}

pub struct Editor {
    inner: PlainEditor<()>,
    wrap_width: Option<u32>,
}

impl Editor {
    /// Replaces the text. A composition in progress is dropped with it.
    pub fn set_text(&mut self, text: &str) {
        self.inner.set_text(text);
    }

    /// The text, without any composition in progress.
    pub fn text(&self) -> String {
        self.inner.text().chars().collect()
    }

    /// The text, including any composition in progress.
    pub fn raw_text(&self) -> &str {
        self.inner.raw_text()
    }

    pub fn is_composing(&self) -> bool {
        self.inner.is_composing()
    }

    /// The composition's byte range in `raw_text`.
    pub fn composition(&self) -> Option<core::ops::Range<usize>> {
        self.inner.raw_compose().clone()
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.inner.selected_text()
    }

    /// The selection as a byte range of `raw_text`, in logical order.
    pub fn selection(&self) -> core::ops::Range<usize> {
        self.inner.raw_selection().text_range()
    }

    pub fn selection_ends(&self) -> (usize, usize) {
        let s = self.inner.raw_selection();
        (s.anchor().index(), s.focus().index())
    }

    /// Sets the selection from byte offsets of `raw_text`. Offsets snap to grapheme boundaries.
    pub fn select_bytes(&mut self, system: &mut TextSystem, start: usize, end: usize) {
        let text = self.inner.raw_text();
        let (start, end) = (
            crate::clean::snap_to_grapheme(text, start),
            crate::clean::snap_to_grapheme(text, end),
        );
        let mut d = self.inner.driver(&mut system.fonts, &mut system.layouts);
        d.finish_compose();
        d.select_byte_range(start, end);
    }

    /// Line-breaking width in physical pixels.
    pub fn set_width(&mut self, width: Option<u32>) {
        if self.wrap_width != width {
            self.wrap_width = width;
            self.inner.set_width(width.map(|w| w as f32));
        }
    }

    /// Applies one operation. Parley forbids changing text during a composition, so anything
    /// other than a composition operation commits it first; no sequence of operations can panic.
    pub fn apply(&mut self, system: &mut TextSystem, op: EditOp) {
        let composed = self.inner.raw_compose().clone();
        let selection = if let Some(range) = &composed {
            range.end..range.end
        } else {
            self.inner.raw_selection().text_range()
        };
        let deletion = if selection.is_empty() {
            let text = self.inner.raw_text();
            match op {
                EditOp::Backspace => Some(
                    crate::clean::snap_to_grapheme(text, selection.start.saturating_sub(1))
                        ..selection.end,
                ),
                EditOp::Delete => {
                    Some(selection.start..crate::clean::next_grapheme(text, selection.end))
                }
                _ => None,
            }
        } else {
            Some(selection)
        };
        let mut d = self.inner.driver(&mut system.fonts, &mut system.layouts);
        if !matches!(op, EditOp::Compose { .. } | EditOp::CancelCompose)
            && let Some(composed) = composed
        {
            // Parley leaves the caret where the composition began; what's typed next goes after it.
            d.finish_compose();
            d.move_to_byte(composed.end);
        }
        match op {
            EditOp::Insert(text) => d.insert_or_replace_selection(text),
            EditOp::Backspace | EditOp::Delete => {
                if let Some(range) = deletion {
                    d.select_byte_range(range.start, range.end);
                    d.insert_or_replace_selection("");
                }
            }
            EditOp::BackspaceWord => d.backdelete_word(),
            EditOp::DeleteWord => d.delete_word(),
            EditOp::Left { extend: false } => d.move_left(),
            EditOp::Left { extend: true } => d.select_left(),
            EditOp::Right { extend: false } => d.move_right(),
            EditOp::Right { extend: true } => d.select_right(),
            EditOp::WordLeft { extend } => {
                d.refresh_layout();
                move_word(&mut d, false, extend);
            }
            EditOp::WordRight { extend } => {
                d.refresh_layout();
                move_word(&mut d, true, extend);
            }
            EditOp::Up { extend: false } => d.move_up(),
            EditOp::Up { extend: true } => d.select_up(),
            EditOp::Down { extend: false } => d.move_down(),
            EditOp::Down { extend: true } => d.select_down(),
            EditOp::LineStart { extend: false } => d.move_to_line_start(),
            EditOp::LineStart { extend: true } => d.select_to_line_start(),
            EditOp::LineEnd { extend: false } => d.move_to_line_end(),
            EditOp::LineEnd { extend: true } => d.select_to_line_end(),
            EditOp::TextStart { extend: false } => d.move_to_text_start(),
            EditOp::TextStart { extend: true } => d.select_to_text_start(),
            EditOp::TextEnd { extend: false } => d.move_to_text_end(),
            EditOp::TextEnd { extend: true } => d.select_to_text_end(),
            EditOp::SelectAll => d.select_all(),
            EditOp::PointTo {
                x,
                y,
                extend: false,
            } => d.move_to_point(x, y),
            EditOp::PointTo { x, y, extend: true } => d.extend_selection_to_point(x, y),
            EditOp::SelectWordAt { x, y } => d.select_word_at_point(x, y),
            EditOp::SelectLineAt { x, y } => d.select_hard_line_at_point(x, y),
            EditOp::Compose { text, cursor } => d.set_compose(text, cursor),
            EditOp::CancelCompose => d.clear_compose(),
            // Already done above, if there was one.
            EditOp::FinishCompose => {}
        }
    }

    /// Brings the layout up to date. Reads below see the state as of the last call.
    pub fn refresh(&mut self, system: &mut TextSystem) {
        self.inner
            .refresh_layout(&mut system.fonts, &mut system.layouts);
    }

    /// Width of the text in physical pixels, after `refresh`.
    pub fn width(&self) -> u32 {
        self.inner
            .try_layout()
            .map_or(0, |l| crate::ceil(l.width()))
    }

    /// Whether the text reads right to left, after `refresh`.
    pub fn is_rtl(&self) -> bool {
        self.inner.try_layout().is_some_and(|l| l.is_rtl())
    }

    pub fn height(&self) -> u32 {
        self.inner
            .try_layout()
            .map_or(0, |l| crate::ceil(l.height()))
    }

    /// Height of the first lines only, after `refresh`.
    pub fn height_of(&self, lines: usize) -> u32 {
        let heights = self.inner.try_layout().into_iter().flat_map(|l| l.lines().take(lines));
        crate::ceil(heights.map(|line| line.metrics().line_height).sum())
    }

    pub fn baseline(&self) -> i32 {
        self.inner
            .try_layout()
            .and_then(|l| l.first_baseline())
            .map_or(0, |b| b as i32)
    }

    pub fn lines(&self) -> usize {
        self.inner.try_layout().map_or(0, |l| l.len())
    }

    pub fn caret(&self) -> Option<Bounds> {
        self.inner.try_layout()?;
        self.inner.cursor_geometry(1.0).map(bounds)
    }

    /// The selected rectangles. Mixed-direction text can have several per line.
    pub fn selection_rects(&self) -> Vec<Bounds> {
        if self.inner.try_layout().is_none() {
            return Vec::new();
        }
        self.inner
            .selection_geometry()
            .into_iter()
            .map(|(b, _)| bounds(b))
            .collect()
    }

    /// Where a byte range of `raw_text` is drawn, after `refresh`. Mixed-direction text can have several rectangles.
    pub fn rects(&self, range: core::ops::Range<usize>) -> Vec<Bounds> {
        let Some(layout) = self.inner.try_layout() else {
            return Vec::new();
        };
        let anchor = Cursor::from_byte_index(layout, range.start, Affinity::Downstream);
        let focus = Cursor::from_byte_index(layout, range.end, Affinity::Upstream);
        Selection::new(anchor, focus)
            .geometry(layout)
            .into_iter()
            .map(|(b, _)| bounds(b))
            .collect()
    }

    pub fn paint(&self, system: &mut TextSystem, x: i32, y: i32, draw: impl FnMut(GlyphMask)) {
        if let Some(layout) = self.inner.try_layout() {
            system.paint_layout(layout, x, y, draw);
        }
    }
}

/// Moves to the next word boundary in visual order. Parley's own version stops only when a step
/// stays put, and in some bidi text visual steps cycle, so it never returns. This is its test
/// with a bound: a walk can't visit more positions than there are bytes.
fn move_word(driver: &mut PlainEditorDriver<'_, ()>, right: bool, extend: bool) {
    let selection = *driver.editor.raw_selection();
    let limit = driver.editor.raw_text().len() + 2;
    let Some(layout) = driver.editor.try_layout() else {
        return;
    };
    let mut at = selection.focus();
    for _ in 0..limit {
        let next = if right {
            at.next_visual(layout)
        } else {
            at.previous_visual(layout)
        };
        if next == at {
            break;
        }
        at = next;
        let [Some(left), Some(right_of)] = at.visual_clusters(layout) else {
            break;
        };
        let stop = match (right, left.is_rtl()) {
            (true, true) => left.is_word_boundary() && !left.is_space_or_nbsp(),
            (true, false) => right_of.is_word_boundary() && !left.is_space_or_nbsp(),
            (false, true) => {
                left.is_word_boundary()
                    && (left.is_space_or_nbsp()
                        || (right_of.is_word_boundary() && !right_of.is_space_or_nbsp()))
            }
            (false, false) => right_of.is_word_boundary() && !right_of.is_space_or_nbsp(),
        };
        if stop {
            break;
        }
    }
    let moved = if extend {
        Selection::new(selection.anchor(), at)
    } else {
        at.into()
    };
    driver.set_selection(moved);
}

pub(crate) fn bounds(b: parley::BoundingBox) -> Bounds {
    let x = crate::raster::round(b.x0 as f32);
    let y = crate::raster::round(b.y0 as f32);
    Bounds {
        x,
        y,
        width: (crate::raster::round(b.x1 as f32) - x).max(0) as u32,
        height: (crate::raster::round(b.y1 as f32) - y).max(0) as u32,
    }
}

impl TextSystem {
    pub fn editor(&mut self, style: &Style) -> Editor {
        let mut inner: PlainEditor<()> =
            PlainEditor::new(style.size.clamp(1, crate::MAX_SIZE) as f32);
        let styles = inner.edit_styles();
        styles.insert(StyleProperty::FontFamily(style.family.font()));
        if let Some(locale) = style.locale.and_then(|l| Language::parse(l).ok()) {
            styles.insert(StyleProperty::Locale(Some(locale)));
        }
        inner.set_base_direction(match style.direction {
            Direction::Auto => BaseDirection::Auto,
            Direction::Ltr => BaseDirection::Ltr,
            Direction::Rtl => BaseDirection::Rtl,
        });
        inner.set_alignment(alignment(style.align));
        Editor { inner, wrap_width: None }
    }
}
