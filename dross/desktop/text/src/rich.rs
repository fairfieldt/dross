//! Text with more than one style in it: bold, italic and fixed-width runs, other fonts and sizes,
//! colors, underlines, finding where a point or a range falls, and moving a caret through it.
use crate::editor::{Bounds, bounds};
use crate::{Align, Direction, Family, FontId, GlyphMask, RunInfo, Style, TextSystem, alignment};
use alloc::{string::String, vec::Vec};
use core::ops::Range;
use parley::{
    Affinity, AlignmentOptions, BaseDirection, Cursor, FontStyle, FontWeight, Layout, OverflowWrap,
    PositionedLayoutItem, Selection, StyleProperty, fontique::Language,
};

/// A place between characters. Where a line wraps, one byte offset is both the end of one line and
/// the start of the next; `upstream` says it's the end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub byte: usize,
    pub upstream: bool,
}
impl Caret {
    pub fn at(byte: usize) -> Self {
        Self {
            byte,
            upstream: false,
        }
    }
    fn of(cursor: Cursor) -> Self {
        Self {
            byte: cursor.index(),
            upstream: cursor.affinity() == Affinity::Upstream,
        }
    }
    fn cursor<B: parley::style::Brush>(self, layout: &Layout<B>) -> Cursor {
        let affinity = if self.upstream {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        Cursor::from_byte_index(layout, self.byte, affinity)
    }
}

/// A run's text color, carried through layout. `None` is the color given when painting.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Ink(Option<u32>);

/// How one byte range of the text differs from the rest. Later spans win where they overlap. A
/// face nobody registered falls back to the regular one, so a missing file costs emphasis only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    /// Snapped back to character boundaries and clamped to the text.
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Option<u32>,
    /// Another registered family. One nobody registered draws as the default.
    pub family: Option<String>,
    /// Another size, in physical pixels.
    pub size: Option<u32>,
}

/// One thing to draw from [`TextSystem::paint_rich`]. A `None` color means the caller's own.
pub enum Mark<'a> {
    Glyph {
        mask: GlyphMask<'a>,
        color: Option<u32>,
    },
    /// An underline or strikethrough.
    Line {
        bounds: Bounds,
        color: Option<u32>,
    },
}

/// Shaped styled text. Lines break anywhere when a word alone is too long, since code and paths
/// in a transcript often are.
pub struct RichLayout {
    inner: Layout<Ink>,
    align: Align,
}
impl RichLayout {
    pub fn width(&self) -> u32 {
        crate::ceil(self.inner.width())
    }
    pub fn height(&self) -> u32 {
        crate::ceil(self.inner.height())
    }
    /// Height of the first lines only.
    pub fn height_of(&self, lines: usize) -> u32 {
        let mut height = 0.0;
        for line in self.inner.lines().take(lines) {
            height += line.metrics().line_height;
        }
        crate::ceil(height)
    }
    pub fn lines(&self) -> usize {
        self.inner.len()
    }
    pub fn is_rtl(&self) -> bool {
        self.inner.is_rtl()
    }
    /// Distance from the top to the first line's baseline.
    pub fn baseline(&self) -> i32 {
        self.inner.first_baseline().map_or(0, |b| b as i32)
    }
    /// Line-break for a new width. Keeps the shaping, which is the expensive part.
    pub fn rewrap(&mut self, width: Option<u32>) {
        self.inner.break_all_lines(width.map(|w| w as f32));
        self.inner
            .align(alignment(self.align), AlignmentOptions::default());
    }
    /// Changes where lines sit in their width. Keeps the shaping.
    pub fn set_align(&mut self, align: Align) {
        self.align = align;
        self.inner
            .align(alignment(self.align), AlignmentOptions::default());
    }
    /// Where a line starts along the layout, and how far it reaches from there, in physical pixels.
    pub fn line_span(&self, line: usize) -> (i32, u32) {
        self.inner.get(line).map_or((0, 0), |line| {
            let metrics = line.metrics();
            (crate::raster::round(metrics.offset), crate::ceil(metrics.advance))
        })
    }
    /// The byte offset nearest a point, in physical pixels from the layout's corner.
    pub fn hit(&self, x: i32, y: i32) -> usize {
        Cursor::from_point(&self.inner, x as f32, y as f32).index()
    }
    /// The word at a point, as a byte range.
    pub fn word_at(&self, x: i32, y: i32) -> Range<usize> {
        Selection::word_from_point(&self.inner, x as f32, y as f32).text_range()
    }
    /// The line at a point, up to its hard breaks, as a byte range.
    pub fn line_at(&self, x: i32, y: i32) -> Range<usize> {
        Selection::hard_line_from_point(&self.inner, x as f32, y as f32).text_range()
    }
    /// Where a byte range is drawn. Mixed-direction text can have several rectangles per line.
    pub fn rects(&self, range: Range<usize>) -> Vec<Bounds> {
        let anchor = Cursor::from_byte_index(&self.inner, range.start, Affinity::Downstream);
        let focus = Cursor::from_byte_index(&self.inner, range.end, Affinity::Upstream);
        Selection::new(anchor, focus)
            .geometry(&self.inner)
            .into_iter()
            .map(|(b, _)| bounds(b))
            .collect()
    }
    /// The byte offset where the line at this height starts.
    pub fn line_start_at(&self, y: u32) -> usize {
        let mut top = 0.0;
        let mut start = 0;
        for line in self.inner.lines() {
            start = line.text_range().start;
            top += line.metrics().line_height;
            if y as f32 <= top {
                break;
            }
        }
        start
    }
    /// The distance from the top to the line holding this byte.
    pub fn line_top(&self, byte: usize) -> u32 {
        let mut top = 0.0;
        for line in self.inner.lines() {
            if line.text_range().end > byte {
                break;
            }
            top += line.metrics().line_height;
        }
        crate::ceil(top).min(self.height())
    }
    /// Where the first lines end, in bytes.
    pub fn end_of_lines(&self, lines: usize) -> usize {
        let last = self.inner.len().min(lines).checked_sub(1);
        last.and_then(|at| self.inner.get(at))
            .map_or(0, |l| l.text_range().end)
    }
    /// How far the first lines reach along the line, in physical pixels.
    pub fn width_of(&self, lines: usize) -> u32 {
        let mut width = 0.0f32;
        for line in self.inner.lines().take(lines) {
            width = width.max(line.metrics().advance);
        }
        crate::ceil(width)
    }
    /// A caret at a point, in physical pixels from the layout's corner.
    pub fn caret_at(&self, x: i32, y: i32) -> Caret {
        Caret::of(Cursor::from_point(&self.inner, x as f32, y as f32))
    }
    /// Where a caret is drawn, one pixel wide.
    pub fn caret_bounds(&self, caret: Caret) -> Bounds {
        bounds(caret.cursor(&self.inner).geometry(&self.inner, 1.0))
    }
    /// One character to the right as the text is seen. The same caret at the end of the text.
    pub fn caret_right(&self, caret: Caret) -> Caret {
        Caret::of(caret.cursor(&self.inner).next_visual(&self.inner))
    }
    pub fn caret_left(&self, caret: Caret) -> Caret {
        Caret::of(caret.cursor(&self.inner).previous_visual(&self.inner))
    }
    /// The next word boundary after the caret, in the text's order rather than as it's seen: Parley's
    /// visual word steps can cycle forever in bidi text, and these can't.
    pub fn caret_word_right(&self, caret: Caret) -> Caret {
        Caret::of(caret.cursor(&self.inner).next_logical_word(&self.inner))
    }
    /// The word boundary before the caret, in the text's order.
    pub fn caret_word_left(&self, caret: Caret) -> Caret {
        Caret::of(caret.cursor(&self.inner).previous_logical_word(&self.inner))
    }
    pub fn caret_line_start(&self, caret: Caret) -> Caret {
        let selection = Selection::from(caret.cursor(&self.inner));
        Caret::of(selection.line_start(&self.inner, false).focus())
    }
    pub fn caret_line_end(&self, caret: Caret) -> Caret {
        let selection = Selection::from(caret.cursor(&self.inner));
        Caret::of(selection.line_end(&self.inner, false).focus())
    }
    /// The index of the line a caret is on.
    pub fn caret_line(&self, caret: Caret) -> usize {
        let top = caret.cursor(&self.inner).geometry(&self.inner, 0.0);
        let middle = ((top.y0 + top.y1) / 2.0) as f32;
        self.inner
            .lines()
            .position(|line| middle < line.metrics().block_max_coord)
            .unwrap_or(self.inner.len().saturating_sub(1))
    }
    /// The caret nearest this distance along a line, in physical pixels.
    pub fn caret_on_line(&self, line: usize, x: i32) -> Caret {
        let Some(line) = self.inner.get(line) else {
            return Caret::at(0);
        };
        let metrics = line.metrics();
        let y = (metrics.block_max_coord + metrics.block_min_coord) / 2.0;
        Caret::of(Cursor::from_point(&self.inner, x as f32, y))
    }
    /// The top and bottom of each line, in physical pixels from the layout's corner.
    pub fn line_extents(&self) -> Vec<(u32, u32)> {
        self.inner
            .lines()
            .map(|line| {
                let metrics = line.metrics();
                (
                    metrics.block_min_coord.max(0.0) as u32,
                    crate::ceil(metrics.block_max_coord),
                )
            })
            .collect()
    }
    pub fn runs(&self) -> Vec<RunInfo> {
        let mut runs = Vec::new();
        for line in self.inner.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let run = glyphs.run();
                runs.push(RunInfo {
                    font: FontId::of(run.font()),
                    rtl: run.is_rtl(),
                    glyphs: glyphs.glyphs().count(),
                    missing: glyphs.glyphs().filter(|g| g.id == 0).count(),
                });
            }
        }
        runs
    }
}

fn snap(text: &str, range: &Range<usize>) -> Option<Range<usize>> {
    let start = text.floor_char_boundary(range.start);
    let end = text.floor_char_boundary(range.end);
    (start < end).then_some(start..end)
}

impl TextSystem {
    /// Shapes styled `text` and breaks lines at `width` physical pixels.
    pub fn layout_rich(
        &mut self,
        text: &str,
        style: &Style,
        spans: &[Span],
        width: Option<u32>,
    ) -> RichLayout {
        let mut builder = self.rich.ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(style.family.font()));
        builder.push_default(StyleProperty::FontSize(
            style.size.clamp(1, crate::MAX_SIZE) as f32
        ));
        builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        if let Some(locale) = style.locale.and_then(|l| Language::parse(l).ok()) {
            builder.push_default(StyleProperty::Locale(Some(locale)));
        }
        for span in spans {
            let Some(range) = snap(text, &span.range) else {
                continue;
            };
            if span.bold {
                builder.push(FontWeight::BOLD, range.clone());
            }
            if span.italic {
                builder.push(FontStyle::Italic, range.clone());
            }
            if span.mono {
                builder.push(StyleProperty::FontFamily(Family::Mono.font()), range.clone());
            }
            if let Some(family) = &span.family {
                let font = parley::FontFamily::List(alloc::borrow::Cow::Owned(alloc::vec![
                    parley::FontFamilyName::named(family),
                    parley::FontFamilyName::Generic(parley::GenericFamily::SansSerif),
                ]));
                builder.push(StyleProperty::FontFamily(font), range.clone());
            }
            if let Some(size) = span.size {
                let size = size.clamp(1, crate::MAX_SIZE) as f32;
                builder.push(StyleProperty::FontSize(size), range.clone());
            }
            if span.underline {
                builder.push(StyleProperty::Underline(true), range.clone());
            }
            if span.strike {
                builder.push(StyleProperty::Strikethrough(true), range.clone());
            }
            if span.color.is_some() {
                builder.push(StyleProperty::Brush(Ink(span.color)), range);
            }
        }
        builder.set_base_direction(match style.direction {
            Direction::Auto => BaseDirection::Auto,
            Direction::Ltr => BaseDirection::Ltr,
            Direction::Rtl => BaseDirection::Rtl,
        });
        let inner = builder.build(text);
        let mut layout = RichLayout {
            inner,
            align: style.align,
        };
        layout.rewrap(width);
        layout
    }

    /// Calls `draw` with what makes up the text, with the layout's corner at `x, y`. `lines`
    /// limits it to the first lines.
    pub fn paint_rich(
        &mut self,
        layout: &RichLayout,
        x: i32,
        y: i32,
        lines: Option<usize>,
        mut draw: impl FnMut(Mark),
    ) {
        let lines = lines.unwrap_or(usize::MAX);
        for line in layout.inner.lines().take(lines) {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let style = glyphs.style();
                let color = style.brush.0;
                self.paint_run(&glyphs, x, y, |mask| draw(Mark::Glyph { mask, color }));
                let metrics = glyphs.run().font_metrics();
                let decorations = [
                    (
                        style.underline.is_some(),
                        metrics.underline_offset,
                        metrics.underline_size,
                    ),
                    (
                        style.strikethrough.is_some(),
                        metrics.strikethrough_offset,
                        metrics.strikethrough_size,
                    ),
                ];
                for (on, offset, size) in decorations {
                    if on {
                        let top = glyphs.baseline() - offset;
                        draw(Mark::Line {
                            bounds: Bounds {
                                x: x.saturating_add(crate::raster::round(glyphs.offset())),
                                y: y.saturating_add(crate::raster::round(top)),
                                width: crate::ceil(glyphs.advance()),
                                height: crate::ceil(size).max(1),
                            },
                            color,
                        });
                    }
                }
            }
        }
    }
}
