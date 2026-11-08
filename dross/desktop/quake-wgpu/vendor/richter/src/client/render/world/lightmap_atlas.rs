//! Immutable lightmap pages shared by the brush models in one BSP.
const PAGE: usize = 256;
#[derive(Clone, Copy, Debug)]
struct Rect {
    page: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}
impl Rect {
    fn uv(self, uv: [f32; 2]) -> [f32; 2] {
        [
            ((self.x as f32) + uv[0] * self.width as f32) / PAGE as f32,
            ((self.y as f32) + uv[1] * self.height as f32) / PAGE as f32,
        ]
    }
}
struct Page {
    planes: [Vec<u8>; 4],
    x: usize,
    y: usize,
    row_height: usize,
}
impl Page {
    fn new() -> Self {
        Self {
            planes: std::array::from_fn(|_| vec![0; PAGE * PAGE]),
            x: 0,
            y: 0,
            row_height: 0,
        }
    }
    fn place(&mut self, page: usize, width: usize, height: usize) -> Option<Rect> {
        let (w, h) = (width + 2, height + 2);
        if w > PAGE || h > PAGE {
            return None;
        }
        let (mut x, mut y, mut row_height) = (self.x, self.y, self.row_height);
        if x + w > PAGE {
            x = 0;
            y += row_height;
            row_height = 0;
        }
        if y + h > PAGE {
            return None;
        }
        self.x = x + w;
        self.y = y;
        self.row_height = row_height.max(h);
        Some(Rect {
            page,
            x: x + 1,
            y: y + 1,
            width,
            height,
        })
    }
    fn write(&mut self, rect: Rect, slot: usize, data: &[u8]) {
        assert_eq!(data.len(), rect.width * rect.height);
        // Replicate each edge/corner into the one-pixel gutter. Linear sampling
        // keeps the former standalone texture's clamp-to-edge behavior.
        for dy in 0..rect.height + 2 {
            for dx in 0..rect.width + 2 {
                let source_x = dx.saturating_sub(1).min(rect.width - 1);
                let source_y = dy.saturating_sub(1).min(rect.height - 1);
                self.planes[slot][(rect.y + dy - 1) * PAGE + rect.x + dx - 1] =
                    data[source_y * rect.width + source_x];
            }
        }
    }
}

use super::BindGroupLayoutId;
use crate::{
    client::render::{GraphicsState, LightmapData, TextureData},
    common::bsp::BspData,
};
use std::borrow::Cow;
struct GpuPage {
    _textures: [wgpu::Texture; 4],
    bind_group: wgpu::BindGroup,
}
pub(super) struct LightmapAtlas {
    rects: Vec<Option<Rect>>,
    pages: Vec<GpuPage>,
}
impl LightmapAtlas {
    pub fn new(state: &GraphicsState, bsp: &BspData) -> Self {
        let mut pages = vec![Page::new()];
        let mut rects = vec![None; bsp.faces().len()];
        for (id, face) in bsp.faces().iter().enumerate() {
            if bsp.texinfo()[face.texinfo_id].special {
                continue;
            }
            let maps = bsp.face_lightmaps(id);
            let Some(first) = maps.first() else {
                continue;
            };
            let (width, height) = (first.width() as usize, first.height() as usize);
            // The BSP loader rejects non-special extents above 2000, so a
            // lightmap is at most 126 samples on either axis, plus its gutter.
            assert!(width > 0 && height > 0 && width + 2 <= PAGE && height + 2 <= PAGE);
            let last = pages.len() - 1;
            let rect = match pages[last].place(last, width, height) {
                Some(rect) => rect,
                None => {
                    pages.push(Page::new());
                    let next = pages.len() - 1;
                    pages[next].place(next, width, height).unwrap()
                }
            };
            for (slot, map) in maps.iter().enumerate() {
                pages[rect.page].write(rect, slot, map.data());
            }
            rects[id] = Some(rect);
        }
        let pages = pages
            .into_iter()
            .map(|page| {
                let textures: [wgpu::Texture; 4] = std::array::from_fn(|slot| {
                    state.create_texture(
                        Some("BSP lightmap atlas"),
                        PAGE as u32,
                        PAGE as u32,
                        &TextureData::Lightmap(LightmapData {
                            lightmap: Cow::Borrowed(&page.planes[slot]),
                        }),
                    )
                });
                let views: [_; 4] =
                    std::array::from_fn(|i| textures[i].create_view(&Default::default()));
                let entries: [_; 4] = std::array::from_fn(|i| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: wgpu::BindingResource::TextureView(&views[i]),
                });
                let bind_group = state
                    .device()
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("BSP lightmap atlas"),
                        layout: state
                            .brush_pipeline()
                            .bind_group_layout(BindGroupLayoutId::PerFace),
                        entries: &entries,
                    });
                GpuPage {
                    _textures: textures,
                    bind_group,
                }
            })
            .collect();
        Self { rects, pages }
    }
    pub fn uv(&self, face: usize, uv: [f32; 2]) -> [f32; 2] {
        self.rects[face].map_or([0.; 2], |rect| {
            rect.uv([
                if uv[0].is_finite() { uv[0] } else { 0.5 },
                if uv[1].is_finite() { uv[1] } else { 0.5 },
            ])
        })
    }
    pub fn page(&self, face: usize) -> usize {
        self.rects[face].map_or(0, |r| r.page)
    }
    pub fn bind_group(&self, page: usize) -> &wgpu::BindGroup {
        &self.pages[page].bind_group
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bilinear(data: &[u8], width: usize, height: usize, uv: [f32; 2]) -> f32 {
        let x = uv[0] * width as f32 - 0.5;
        let y = uv[1] * height as f32 - 0.5;
        let (ix, iy) = (x.floor() as isize, y.floor() as isize);
        let fetch = |dx, dy| {
            data[(iy + dy).clamp(0, height as isize - 1) as usize * width
                + (ix + dx).clamp(0, width as isize - 1) as usize] as f32
        };
        let (fx, fy) = (x - x.floor(), y - y.floor());
        (fetch(0, 0) * (1. - fx) + fetch(1, 0) * fx) * (1. - fy)
            + (fetch(0, 1) * (1. - fx) + fetch(1, 1) * fx) * fy
    }
    #[test]
    fn gutters_preserve_clamped_linear_samples_and_style_planes() {
        let mut page = Page::new();
        let a = page.place(0, 3, 2).unwrap();
        let b = page.place(0, 3, 2).unwrap();
        page.write(a, 0, &[10, 20, 30, 40, 50, 60]);
        page.write(b, 0, &[200; 6]);
        page.write(a, 1, &[100; 6]);
        for x in [-0.01, 0., 0.1, 0.5, 0.9, 1., 1.01] {
            for y in [-0.01, 0., 0.5, 1., 1.01] {
                let uv = [x, y];
                let old = bilinear(&[10, 20, 30, 40, 50, 60], 3, 2, uv);
                assert!((old - bilinear(&page.planes[0], PAGE, PAGE, a.uv(uv))).abs() < 0.002);
                assert!((100. - bilinear(&page.planes[1], PAGE, PAGE, a.uv(uv))).abs() < 0.002);
                assert_eq!(bilinear(&page.planes[2], PAGE, PAGE, a.uv(uv)), 0.);
            }
        }
    }
    #[test]
    fn packing_is_nonoverlapping_and_rejects_an_overflow_without_mutation() {
        let mut page = Page::new();
        let mut rects = Vec::new();
        while let Some(rect) = page.place(0, 126, 126) {
            rects.push(rect);
        }
        assert_eq!(rects.len(), 4);
        assert_eq!(page.place(0, 126, 126).map(|r| (r.x, r.y)), None);
        for (i, rect) in rects.iter().enumerate() {
            page.write(*rect, 0, &vec![i as u8 + 1; 126 * 126]);
        }
        for (i, rect) in rects.iter().enumerate() {
            assert!(
                (bilinear(&page.planes[0], PAGE, PAGE, rect.uv([0.5; 2])) - (i + 1) as f32).abs()
                    < 0.001
            );
        }
    }
}
