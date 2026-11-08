//! Immutable lightmap pages shared by the brush models in one BSP.
mod packing;
use self::packing::{Page, Rect, PAGE};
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

