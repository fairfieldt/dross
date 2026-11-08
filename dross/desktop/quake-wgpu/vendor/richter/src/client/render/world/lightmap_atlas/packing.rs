//! Immutable lightmap pages shared by the brush models in one BSP.
pub(super) const PAGE: usize = 256;
#[derive(Clone, Copy, Debug)]
pub(super) struct Rect {
    pub(super) page: usize,
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}
impl Rect {
    pub(super) fn uv(self, uv: [f32; 2]) -> [f32; 2] {
        [
            ((self.x as f32) + uv[0] * self.width as f32) / PAGE as f32,
            ((self.y as f32) + uv[1] * self.height as f32) / PAGE as f32,
        ]
    }
}
pub(super) struct Page {
    pub(super) planes: [Vec<u8>; 4],
    x: usize,
    y: usize,
    row_height: usize,
}
impl Page {
    pub(super) fn new() -> Self {
        Self {
            planes: std::array::from_fn(|_| vec![0; PAGE * PAGE]),
            x: 0,
            y: 0,
            row_height: 0,
        }
    }
    pub(super) fn place(&mut self, page: usize, width: usize, height: usize) -> Option<Rect> {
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
    pub(super) fn write(&mut self, rect: Rect, slot: usize, data: &[u8]) {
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

#[cfg(test)]
mod tests {
    use super::*;
    fn bilinear(data: &[u8], width: usize, height: usize, uv: [f32; 2]) -> f32 {
        let x = uv[0] * width as f32 - 0.5;
        let y = uv[1] * height as f32 - 0.5;
        let (ix, iy) = (x.floor() as isize, y.floor() as isize);
        let fetch = |dx: isize, dy: isize| {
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
