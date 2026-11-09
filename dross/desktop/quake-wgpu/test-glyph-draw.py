#!/usr/bin/env python3
"""CPU regression: execute the real glyph expansion/submission with a recording pass.

Only the device/queue/pass are stand-ins. The renderer methods, instance/command
layouts and screen coordinate functions come from the production Rust sources.
No PAK, graphics adapter, Cargo dependencies or shader compiler are needed.
"""
from pathlib import Path
import os
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent
UI = ROOT / 'vendor/richter/src/client/render/ui'


def item(source, marker):
    start = source.index(marker)
    brace = source.index('{', start)
    depth = 1
    end = brace + 1
    while depth:
        depth += (source[end] == '{') - (source[end] == '}')
        end += 1
    return source[start:end]


def main():
    glyph = (UI / 'glyph.rs').read_text()
    ui = (UI / 'mod.rs').read_text()
    fixture = r'''
#![allow(dead_code, private_interfaces)]
use std::cell::Cell;
#[derive(Clone, Copy, Debug)]
struct Vector2<T> { x: T, y: T }
impl<T> Vector2<T> { fn new(x: T, y: T) -> Self { Self { x, y } } }
#[derive(Clone, Copy)]
struct Extent2d { width: u32, height: u32 }
mod layout { include!("LAYOUT_SOURCE"); }
use layout::{Anchor, ScreenPosition};
const GLYPH_WIDTH: usize = 8;
const GLYPH_HEIGHT: usize = 8;
#[repr(C)]
#[derive(Clone, Copy, Debug)]
GLYPH_INSTANCE
GLYPH_COMMAND
TRANSLATE
SCALE
struct Buffer;
impl Buffer { fn slice(&self, _: std::ops::RangeFull) {} }
struct Pipeline;
impl Pipeline {
    fn pipeline(&self) -> &Self { self }
    fn instance_buffer(&self) -> &Buffer { &Buffer }
    fn vertex_buffer(&self) -> &Buffer { &Buffer }
}
struct Queue { uploaded: Cell<usize> }
impl Queue {
    fn write_buffer(&self, _: &Buffer, _: u64, bytes: &[u8]) {
        self.uploaded.set(bytes.len() / std::mem::size_of::<GlyphInstance>());
    }
}
struct GraphicsState { queue: Queue }
impl GraphicsState {
    fn queue(&self) -> &Queue { &self.queue }
    fn glyph_pipeline(&self) -> &Pipeline { &Pipeline }
    fn quad_pipeline(&self) -> &Pipeline { &Pipeline }
}
mod wgpu {
    pub struct RenderPass<'a> { pub instances: std::ops::Range<u32>, pub marker: std::marker::PhantomData<&'a ()> }
    impl RenderPass<'_> {
        pub fn set_pipeline(&mut self, _: &super::Pipeline) {}
        pub fn set_vertex_buffer(&mut self, _: u32, _: ()) {}
        pub fn set_bind_group(&mut self, _: u32, _: &(), _: &[u32]) {}
        pub fn draw(&mut self, vertices: std::ops::Range<u32>, instances: std::ops::Range<u32>) {
            assert_eq!(vertices, 0..6);
            self.instances = instances;
        }
    }
}
unsafe fn any_slice_as_bytes<T>(slice: &[T]) -> &[u8] {
    std::slice::from_raw_parts(slice.as_ptr().cast(), std::mem::size_of_val(slice))
}
struct GlyphRenderer { const_bind_group: () }
impl GlyphRenderer {
GENERATE_INSTANCES
RECORD_DRAW
}
fn main() {
    let renderer = GlyphRenderer { const_bind_group: () };
    let size = Extent2d { width: 640, height: 400 };
    for cursor in [false, true] {
        let mut commands: Vec<_> = ["Resume game", "New game", "Console", "Quit"]
            .iter().enumerate().map(|(i, text)| GlyphRendererCommand::Text {
                text: text.to_string(),
                position: ScreenPosition::Absolute(Anchor::absolute_xy(100, 300 - i as i32 * 16)),
                anchor: Anchor::TOP_LEFT, scale: 2.0,
            }).collect();
        if cursor { commands.push(GlyphRendererCommand::Glyph {
            glyph_id: 141, position: ScreenPosition::Absolute(Anchor::absolute_xy(84, 300)),
            anchor: Anchor::TOP_LEFT, scale: 2.0,
        }); }
        check(&renderer, &commands, size, 30 + u32::from(cursor));
    }
    // A single long string and a string clipped at the right edge have different
    // command and instance counts too. Empty strings must submit no instances.
    for (text, x, expected) in [("console echo", 16, 12), ("abcdef", 624, 2), ("", 0, 0)] {
        check(&renderer, &[GlyphRendererCommand::Text {
            text: text.into(), position: ScreenPosition::Absolute(Anchor::absolute_xy(x, 100)),
            anchor: Anchor::TOP_LEFT, scale: 1.0,
        }], size, expected);
    }
    check(&renderer, &[], size, 0);
}
fn check(renderer: &GlyphRenderer, commands: &[GlyphRendererCommand], size: Extent2d, expected: u32) {
    let generated = renderer.generate_instances(commands, size);
    let state = GraphicsState { queue: Queue { uploaded: Cell::new(0) } };
    let mut pass = wgpu::RenderPass { instances: 0..0, marker: std::marker::PhantomData };
    renderer.record_draw(&state, &mut pass, size, commands);
    assert_eq!(generated.len(), expected as usize);
    let submitted = pass.instances.len();
    let visible: String = generated.iter().take(submitted)
        .map(|instance| char::from_u32(instance.layer).unwrap()).collect();
    println!("commands={} generated={} uploaded={} submitted={} visible={:?}",
        commands.len(), generated.len(), state.queue.uploaded.get(), submitted, visible);
    assert_eq!(state.queue.uploaded.get(), generated.len());
    assert_eq!(pass.instances, 0..generated.len() as u32, "all uploaded glyphs must be drawn");
}
'''
    replacements = {
        'LAYOUT_SOURCE': str(UI / 'layout.rs'),
        'GLYPH_INSTANCE': item(glyph, 'pub struct GlyphInstance'),
        'GLYPH_COMMAND': item(glyph, 'pub enum GlyphRendererCommand'),
        'TRANSLATE': item(ui, 'pub fn screen_space_vertex_translate'),
        'SCALE': item(ui, 'pub fn screen_space_vertex_scale'),
        'GENERATE_INSTANCES': item(glyph, 'pub fn generate_instances'),
        'RECORD_DRAW': item(glyph, "pub fn record_draw<'a>"),
    }
    for marker, value in replacements.items():
        fixture = fixture.replace(marker, value)
    with tempfile.TemporaryDirectory(prefix='quake-glyph-draw-') as tmp:
        source = Path(tmp) / 'glyph-draw.rs'
        binary = Path(tmp) / 'glyph-draw'
        source.write_text(fixture)
        subprocess.run([os.environ.get('RUSTC', 'rustc'), '--edition=2021', str(source), '-o', str(binary)], check=True)
        subprocess.run([str(binary)], check=True)


if __name__ == '__main__':
    main()
