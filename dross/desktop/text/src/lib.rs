//! Unicode text for Oscar: fonts from memory, shaping, bidi, line breaking, glyph masks.
//! No syscalls or global state, and no system font lookup: a font is whatever the caller
//! registered. Parley and skrifa stay behind this API.
#![no_std]

extern crate alloc;

mod cache;
pub mod clean;
pub mod corpus;
mod editor;
mod raster;
mod rich;
mod truncate;

use alloc::{string::String, sync::Arc, vec::Vec};
use parley::{
    Alignment, AlignmentOptions, BaseDirection, FontContext, FontFamily, GenericFamily, GlyphRun,
    Layout, LayoutContext, OverflowWrap, PositionedLayoutItem, StyleProperty, style::Brush,
    fontique::{Blob, Collection, CollectionOptions, Language, Script, SourceCache},
};

pub use cache::CacheStats;
pub use editor::{Bounds, EditOp, Editor};
pub use rich::{Caret, Mark, RichLayout, Span};
pub use truncate::Truncate;

use cache::{GlyphCache, GlyphKey};
use raster::Rasterizer;

/// Largest font size in pixels. Bounds the size of one glyph's mask.
pub const MAX_SIZE: u32 = 256;

/// Whether this build breaks lines in Thai, Lao, Khmer and Burmese, and finds words in those and in Chinese and
/// Japanese, by dictionary: 2.9 MiB of data in every program that draws text. Not on a 32-bit Dross machine (the VAIO's
/// 112 MB): there lines in those four break only where the Unicode rules alone allow (at spaces and punctuation), and
/// words in all six are found by those rules alone. Lines of Chinese and Japanese break the same either way.
pub const COMPLEX_SCRIPTS: bool = cfg!(any(target_pointer_width = "64", target_family = "wasm"));

const SANS: &str = "Noto Sans";
const MONO: &str = "Noto Sans Mono";
const SERIF: &str = "TeX Gyre Termes";
const CJK_JP: &str = "Noto Sans CJK JP";
const CJK_SC: &str = "Noto Sans CJK SC";
const EMOJI: &str = "Noto Emoji";
const SYMBOLS: &str = "Noto Sans Symbols 2";

/// Which family serves a script, and for which language. Families nobody registered
/// are skipped, so a script without a font displays `.notdef` boxes with correct layout.
const FALLBACKS: &[(&[u8; 4], Option<&str>, &[&str])] = &[
    (b"Arab", None, &["Noto Sans Arabic"]),
    (b"Hebr", None, &["Noto Sans Hebrew"]),
    (b"Deva", None, &["Noto Sans Devanagari"]),
    (b"Thai", None, &["Noto Sans Thai"]),
    (b"Hira", None, &[CJK_JP, CJK_SC, WINDOWS_JP, WINDOWS_SC]),
    (b"Kana", None, &[CJK_JP, CJK_SC, WINDOWS_JP, WINDOWS_SC]),
    // Han unification: one code point can need different glyphs per language.
    (b"Hani", Some("ja"), &[CJK_JP, CJK_SC, WINDOWS_JP, WINDOWS_SC]),
    (b"Hani", None, &[CJK_SC, CJK_JP, WINDOWS_SC, WINDOWS_JP]),
];
/// What Windows has for Japanese and Chinese, which a program there registers from the system's fonts when it ships
/// without Noto's: oscar-scrawl-host does.
const WINDOWS_JP: &str = "Yu Gothic";
const WINDOWS_SC: &str = "Microsoft YaHei";

/// A registered font file's face, as reported for each run of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FontId {
    blob: u64,
    index: u32,
}
impl FontId {
    pub(crate) fn of(font: &parley::FontData) -> Self {
        Self {
            blob: font.data.id(),
            index: font.index,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Family {
    #[default]
    Sans,
    Serif,
    Mono,
}
impl Family {
    pub(crate) fn font(self) -> FontFamily<'static> {
        match self {
            Self::Sans => FontFamily::from(GenericFamily::SansSerif),
            Self::Serif => FontFamily::from(GenericFamily::Serif),
            Self::Mono => FontFamily::from(GenericFamily::Monospace),
        }
    }
}

/// Paragraph direction. `Auto` follows the first strong character, which suits user
/// content; interface text passes the locale's direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Auto,
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug)]
pub struct Style<'a> {
    /// Physical pixels, clamped to `1..=MAX_SIZE`.
    pub size: u32,
    pub family: Family,
    /// BCP 47 language of the text. Selects regional glyphs and line-breaking rules.
    pub locale: Option<&'a str>,
    pub direction: Direction,
    pub align: Align,
}
impl Default for Style<'_> {
    fn default() -> Self {
        Self {
            size: 13,
            family: Family::Sans,
            locale: None,
            direction: Direction::Auto,
            align: Align::Start,
        }
    }
}

/// One glyph's coverage, positioned relative to the origin given to `paint`.
pub struct GlyphMask<'a> {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// `width * height` bytes of 8-bit coverage, top row first.
    pub coverage: &'a [u8],
}

/// Facts about one shaped run, for tests and diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct RunInfo {
    pub font: FontId,
    pub rtl: bool,
    pub glyphs: usize,
    pub missing: usize,
}

/// Shaped paragraphs. Rewrapping is far cheaper than laying out again, so keep this while
/// the text and style are unchanged.
pub struct TextLayout {
    inner: Layout<()>,
    align: Align,
}
impl TextLayout {
    pub fn width(&self) -> u32 {
        ceil(self.inner.width())
    }
    pub fn height(&self) -> u32 {
        ceil(self.inner.height())
    }
    /// Distance from the top to the first line's baseline.
    pub fn baseline(&self) -> i32 {
        self.inner.first_baseline().map_or(0, |b| b as i32)
    }
    pub fn lines(&self) -> usize {
        self.inner.len()
    }
    pub fn is_rtl(&self) -> bool {
        self.inner.is_rtl()
    }
    /// Where a byte range is drawn. Mixed-direction text can have several rectangles per line.
    pub fn rects(&self, range: core::ops::Range<usize>) -> Vec<Bounds> {
        let anchor = parley::Cursor::from_byte_index(&self.inner, range.start, parley::Affinity::Downstream);
        let focus = parley::Cursor::from_byte_index(&self.inner, range.end, parley::Affinity::Upstream);
        parley::Selection::new(anchor, focus)
            .geometry(&self.inner)
            .into_iter()
            .map(|(b, _)| editor::bounds(b))
            .collect()
    }
    /// Line-break for a new width. `None` keeps each paragraph on one line.
    pub fn rewrap(&mut self, width: Option<u32>) {
        self.inner.break_all_lines(width.map(|w| w as f32));
        self.inner
            .align(alignment(self.align), AlignmentOptions::default());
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

fn ceil(value: f32) -> u32 {
    let truncated = value as u32;
    truncated + u32::from(value > truncated as f32)
}
fn alignment(align: Align) -> Alignment {
    match align {
        Align::Start => Alignment::Start,
        Align::Center => Alignment::Center,
        Align::End => Alignment::End,
    }
}

/// Fonts, scratch space and the glyph cache for one thread. All text in a program goes
/// through one of these.
pub struct TextSystem {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    rich: LayoutContext<rich::Ink>,
    raster: Rasterizer,
    cache: GlyphCache,
    families: Vec<String>,
    /// What's registered, for another system over the same fonts.
    fonts_registered: Vec<Blob<u8>>,
}
impl TextSystem {
    /// `cache_bytes` bounds the glyph cache. Every program can afford a few MiB.
    pub fn new(cache_bytes: usize) -> Self {
        Self {
            fonts: FontContext {
                collection: Collection::new(CollectionOptions {
                    shared: false,
                    system_fonts: false,
                }),
                source_cache: SourceCache::default(),
            },
            layouts: LayoutContext::new(),
            rich: LayoutContext::new(),
            raster: Rasterizer::default(),
            cache: GlyphCache::new(cache_bytes),
            families: Vec::new(),
            fonts_registered: Vec::new(),
        }
    }

    /// A new system over the same fonts, for another window of the program. The bytes are shared.
    pub fn another(&self, cache_bytes: usize) -> Self {
        let mut system = Self::new(cache_bytes);
        for blob in &self.fonts_registered {
            system.register_blob(blob.clone());
        }
        system
    }

    /// Adds every face in a font file. The bytes must not change while mapped: nothing may
    /// hold a writable handle to them. A file that isn't a font adds nothing.
    pub fn register(&mut self, bytes: &'static [u8]) -> Vec<FontId> {
        self.register_blob(Blob::new(Arc::new(bytes)))
    }

    /// Adds an immutable owned snapshot. This system and systems made with
    /// `another` retain the bytes; callers need not leak or keep a separate copy.
    pub fn register_owned(&mut self, bytes: Arc<[u8]>) -> Vec<FontId> {
        self.register_blob(Blob::new(Arc::new(bytes)))
    }

    fn register_blob(&mut self, blob: Blob<u8>) -> Vec<FontId> {
        let id = blob.id();
        let faces = self.fonts.collection.register_fonts(blob.clone(), None);
        let mut ids = Vec::new();
        for (family, infos) in faces {
            if let Some(name) = self.fonts.collection.family_name(family) {
                self.families.push(String::from(name));
            }
            ids.extend(infos.iter().map(|info| FontId {
                blob: id,
                index: info.index(),
            }));
        }
        self.configure_fallback();
        if !ids.is_empty() {
            self.fonts_registered.push(blob);
        }
        ids
    }

    fn configure_fallback(&mut self) {
        let collection = &mut self.fonts.collection;
        // These aren't one script, so they can't go in the list below: each text face borrows the
        // other's symbols, as Noto Sans has no arrows or box drawing, then emoji, then the rest,
        // such as the check mark and the keys of a Mac keyboard.
        let (sans, mono) = (collection.family_id(SANS), collection.family_id(MONO));
        let (emoji, symbols) = (collection.family_id(EMOJI), collection.family_id(SYMBOLS));
        let serif = collection.family_id(SERIF);
        collection.set_generic_families(GenericFamily::Serif, [serif, sans, mono, emoji, symbols].into_iter().flatten());
        if sans.is_some() {
            collection.set_generic_families(GenericFamily::SansSerif, [sans, mono, emoji, symbols].into_iter().flatten());
        }
        if mono.is_some() {
            collection.set_generic_families(GenericFamily::Monospace, [mono, sans, emoji, symbols].into_iter().flatten());
        }
        for (script, language, families) in FALLBACKS {
            let ids: Vec<_> = families
                .iter()
                .filter_map(|name| collection.family_id(name))
                .collect();
            let script = Script::from_bytes(**script);
            match language {
                Some(language) => {
                    collection.set_fallbacks((script, *language), ids.into_iter());
                }
                None => {
                    collection.set_fallbacks(script, ids.into_iter());
                }
            }
        }
    }

    /// Shapes `text` and breaks lines at `width` physical pixels.
    pub fn layout(&mut self, text: &str, style: &Style, width: Option<u32>) -> TextLayout {
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(style.family.font()));
        builder.push_default(StyleProperty::FontSize(style.size.clamp(1, MAX_SIZE) as f32));
        // A long file name can't push the rest of what's said out of sight.
        builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        if let Some(locale) = style.locale.and_then(|l| Language::parse(l).ok()) {
            builder.push_default(StyleProperty::Locale(Some(locale)));
        }
        builder.set_base_direction(match style.direction {
            Direction::Auto => BaseDirection::Auto,
            Direction::Ltr => BaseDirection::Ltr,
            Direction::Rtl => BaseDirection::Rtl,
        });
        let inner = builder.build(text);
        let mut layout = TextLayout {
            inner,
            align: style.align,
        };
        layout.rewrap(width);
        layout
    }

    /// Calls `draw` with each glyph's mask, with the layout's top-left corner at `x, y`.
    /// Glyphs are drawn in visual order; a caller composites them with "over".
    pub fn paint(&mut self, layout: &TextLayout, x: i32, y: i32, draw: impl FnMut(GlyphMask)) {
        self.paint_layout(&layout.inner, x, y, draw);
    }

    /// Like `paint`, with the layout's corner `quarters` of a pixel to the right, for what keeps a glyph's mask at each place it
    /// can fall in a pixel and draws from those itself.
    pub fn paint_quarters(&mut self, layout: &TextLayout, quarters: i32, y: i32, mut draw: impl FnMut(GlyphMask)) {
        for line in layout.inner.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                self.paint_run_at(&glyphs, quarters, y, &mut draw);
            }
        }
    }

    pub(crate) fn paint_layout(
        &mut self,
        layout: &Layout<()>,
        x: i32,
        y: i32,
        mut draw: impl FnMut(GlyphMask),
    ) {
        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                self.paint_run(&glyphs, x, y, &mut draw);
            }
        }
    }

    pub(crate) fn paint_run<B: Brush>(
        &mut self,
        glyphs: &GlyphRun<'_, B>,
        x: i32,
        y: i32,
        draw: impl FnMut(GlyphMask),
    ) {
        self.paint_run_at(glyphs, x.saturating_mul(4), y, draw);
    }

    /// Paints a run with its corner this many quarters of a pixel along.
    fn paint_run_at<B: Brush>(
        &mut self,
        glyphs: &GlyphRun<'_, B>,
        quarters: i32,
        y: i32,
        mut draw: impl FnMut(GlyphMask),
    ) {
        let run = glyphs.run();
        let font = run.font();
        let id = FontId::of(font);
        let size = run.font_size();
        let offset = quarters as f32 / 4.0;
        let (x, offset) = if quarters % 4 == 0 { (quarters / 4, 0.0) } else { (0, offset) };
        for glyph in glyphs.positioned_glyphs() {
            let (px, sub) = raster::quantize_x(glyph.x + offset);
            let py = raster::round(glyph.y);
            let key = GlyphKey {
                font: id,
                glyph: glyph.id,
                size: (size * 64.0) as u32,
                subpixel: sub,
            };
            let raster = &mut self.raster;
            let Some(mask) = self
                .cache
                .get_or_insert(key, || raster.render(font, glyph.id, size, sub))
            else {
                continue;
            };
            if mask.width == 0 || mask.height == 0 {
                continue;
            }
            draw(GlyphMask {
                x: x.saturating_add(px).saturating_add(mask.left),
                y: y.saturating_add(py).saturating_add(mask.top),
                width: mask.width,
                height: mask.height,
                coverage: &mask.coverage,
            });
        }
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    /// Names of the registered font families, in registration order.
    pub fn families(&self) -> &[String] {
        &self.families
    }
}

#[cfg(test)]
mod owned_font_tests {
    use super::*;

    #[test]
    fn another_retains_owned_fonts_and_releases_them_after_rendering() {
        let bytes: Arc<[u8]> = Arc::from(&include_bytes!("../../fonts/NotoSans-Regular.ttf")[..]);
        let weak = Arc::downgrade(&bytes);
        let mut first = TextSystem::new(1 << 16);
        assert!(!first.register_owned(bytes.clone()).is_empty());
        let mut second = first.another(1 << 16);
        drop(bytes);
        drop(first);
        assert!(weak.upgrade().is_some());
        let layout = second.layout("Address café", &Style::default(), None);
        assert!(layout.runs().iter().all(|run| run.missing == 0));
        let mut covered = 0;
        second.paint(&layout, 0, 0, |mask| {
            covered += mask.coverage.iter().filter(|v| **v != 0).count();
        });
        assert!(covered > 50);
        drop(layout);
        drop(second);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn static_font_registration_and_another_render_the_same_text() {
        let mut first = TextSystem::new(1 << 16);
        assert!(!first.register(include_bytes!("../../fonts/NotoSans-Regular.ttf")).is_empty());
        let mut second = first.another(1 << 16);
        let sample = "Address café";
        let a = first.layout(sample, &Style::default(), None);
        let b = second.layout(sample, &Style::default(), None);
        assert_eq!((a.width(), a.height()), (b.width(), b.height()));
        let mut first_masks = Vec::new();
        let mut second_masks = Vec::new();
        first.paint(&a, 0, 0, |mask| first_masks.push(mask.coverage.to_vec()));
        second.paint(&b, 0, 0, |mask| second_masks.push(mask.coverage.to_vec()));
        assert!(!first_masks.is_empty());
        assert_eq!(first_masks, second_masks);
    }
}
