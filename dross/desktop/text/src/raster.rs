//! Outlines to coverage masks: skrifa reads and hints, zeno fills.
use crate::cache::Mask;
use alloc::{collections::BTreeMap, vec::Vec};
use parley::FontData;
use skrifa::{
    GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
    },
    raw::FontRef,
};
use zeno::{Command, Format, Mask as ZenoMask, Vector};

// Hinter setup runs font programs. It's worth caching but a window uses only a few sizes.
const MAX_HINTERS: usize = 32;

/// Rounds half away from the pixel below, without std's float methods.
pub(crate) fn round(value: f32) -> i32 {
    floor(value + 0.5)
}
fn floor(value: f32) -> i32 {
    let truncated = value as i32;
    if (truncated as f32) > value {
        truncated - 1
    } else {
        truncated
    }
}
/// Splits a horizontal position into whole pixels and quarters of a pixel.
pub(crate) fn quantize_x(x: f32) -> (i32, u8) {
    let quarters = floor(x * 4.0 + 0.5);
    (quarters.div_euclid(4), quarters.rem_euclid(4) as u8)
}

#[derive(Default)]
pub(crate) struct Rasterizer {
    hinters: BTreeMap<(u64, u32, u32), Option<HintingInstance>>,
    path: Vec<Command>,
}
impl Rasterizer {
    pub fn render(&mut self, font: &FontData, glyph: u32, size: f32, subpixel: u8) -> Option<Mask> {
        let face = FontRef::from_index(font.data.as_ref(), font.index).ok()?;
        let outlines = face.outline_glyphs();
        let outline = outlines.get(GlyphId::new(glyph))?;
        if self.hinters.len() >= MAX_HINTERS {
            self.hinters.clear();
        }
        let hinter = self
            .hinters
            .entry((font.data.id(), font.index, (size * 64.0) as u32))
            .or_insert_with(|| {
                HintingInstance::new(
                    &outlines,
                    Size::new(size),
                    LocationRef::default(),
                    options(),
                )
                .ok()
            });
        self.path.clear();
        let mut pen = Pen {
            path: &mut self.path,
            dx: f32::from(subpixel) / 4.0,
        };
        let settings = match hinter {
            Some(hinter) => DrawSettings::hinted(hinter, false),
            None => DrawSettings::unhinted(Size::new(size), LocationRef::default()),
        };
        outline.draw(settings, &mut pen).ok()?;
        if self.path.is_empty() {
            return None;
        }
        let (coverage, placement) = ZenoMask::new(&self.path[..]).format(Format::Alpha).render();
        Some(Mask {
            left: placement.left,
            top: placement.top,
            width: placement.width,
            height: placement.height,
            coverage,
        })
    }
}

/// Vertical-only hinting: stems and baselines snap to rows, and horizontal positions stay
/// linear so that glyphs can sit at quarter pixels.
fn options() -> HintingOptions {
    HintingOptions {
        engine: Engine::AutoFallback,
        target: Target::Smooth {
            mode: SmoothMode::Light,
            symmetric_rendering: true,
            preserve_linear_metrics: true,
        },
    }
}

struct Pen<'a> {
    path: &'a mut Vec<Command>,
    dx: f32,
}
impl Pen<'_> {
    fn point(&self, x: f32, y: f32) -> Vector {
        Vector::new(x + self.dx, -y)
    }
}
impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.point(x, y);
        self.path.push(Command::MoveTo(p));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.point(x, y);
        self.path.push(Command::LineTo(p));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (c, p) = (self.point(cx, cy), self.point(x, y));
        self.path.push(Command::QuadTo(c, p));
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, p) = (self.point(ax, ay), self.point(bx, by), self.point(x, y));
        self.path.push(Command::CurveTo(a, b, p));
    }
    fn close(&mut self) {
        self.path.push(Command::Close);
    }
}
