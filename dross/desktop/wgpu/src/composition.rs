//! Private candidate for an end-to-end comparison, with integer Canvas semantics.
//! No imported mappings: only completed owned readback reaches Display.
use anyhow::{Result, ensure};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster};
use oscar_desktop::canvas::{Canvas, Painter, Rect, char_w, notdef_box};
use oscar_wgpu::Gpu;
#[path = "composition_metrics.rs"]
mod metrics;
pub use metrics::Stages;
use std::time::Instant;
pub(super) const MAX_WORDS: usize = oscar_desktop::server::TOTAL_PIXELS + 1024 * 1024;
pub(super) const MAX_DRAWS: usize = 65536;
const SHADER: &str = include_str!("composition.wgsl");

pub struct Frame {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) words: Vec<u32>,
    pub(super) draws: Vec<[u32; 12]>,
    failed: bool,
    clip: Rect,
}
impl Frame {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        ensure!(
            width > 0 && height > 0 && width <= 4096 && height <= 4096,
            "frame dimensions"
        );
        Ok(Self {
            width,
            height,
            words: Vec::new(),
            draws: Vec::new(),
            failed: false,
            clip: Rect::new(0, 0, width, height),
        })
    }
    pub fn reset(&mut self) {
        self.clip = self.bounds();
        self.words.clear();
        self.draws.clear();
        self.failed = false;
    }
    pub fn set_clip(&mut self, clip: Rect) {
        self.clip = clip.intersect(self.bounds());
    }
    pub(super) fn check(&self) -> Result<()> {
        ensure!(!self.failed, "recording budget exhausted");
        Ok(())
    }
    // Tight clipped snapshots bound upload cost and avoid signed arithmetic in the shader.
    fn record(&mut self, rect: Rect, clip: Rect, mode: u32, color: u32, source: Option<&[u32]>) {
        let area = rect
            .intersect(clip)
            .intersect(self.bounds())
            .intersect(self.clip);
        if area.w == 0 || area.h == 0 || self.failed {
            return;
        }
        let count = area.w as usize * area.h as usize;
        let offset = self.words.len();
        if source.is_some() {
            if count > MAX_WORDS.saturating_sub(offset) || self.words.try_reserve(count).is_err() {
                self.failed = true;
                return;
            }
            let source = source.unwrap();
            for y in 0..area.h {
                let start = (i64::from(area.y) - i64::from(rect.y) + i64::from(y)) as usize
                    * rect.w as usize
                    + (i64::from(area.x) - i64::from(rect.x)) as usize;
                self.words
                    .extend_from_slice(&source[start..start + area.w as usize]);
            }
        }
        // At most 4096 * 64 invocations per dispatch. Batches below also bound
        // total pixel work; physical queue duration still needs qualification.
        for y in (0..area.h).step_by(64) {
            if self.draws.len() == MAX_DRAWS || self.draws.try_reserve(1).is_err() {
                self.failed = true;
                return;
            }
            self.draws.push([
                area.x as u32,
                area.y as u32 + y,
                area.w,
                (area.h - y).min(64),
                offset as u32 + y * area.w,
                area.w,
                0,
                mode,
                self.width,
                color,
                0,
                0,
            ]);
        }
    }
}
impl Painter for Frame {
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    fn fill(&mut self, r: Rect, color: u32) {
        self.record(r, self.bounds(), 0, color & 0xffffff, None);
    }
    fn desktop(&mut self, color: u32) {
        self.record(self.bounds(), self.bounds(), 3, color & 0xffffff, None);
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        self.record(
            Rect::new(x, y, source.width(), source.height()),
            self.bounds(),
            1,
            0,
            Some(source.pixels()),
        );
    }
    fn mask(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: &[u8],
        color: u32,
        clip: Rect,
    ) {
        let n = u64::from(width) * u64::from(height);
        if n > coverage.len() as u64 {
            return;
        }
        if Rect::new(x, y, width, height)
            .intersect(clip)
            .intersect(self.bounds())
            .w
            == 0
        {
            return;
        }
        if n > MAX_WORDS as u64 {
            self.failed = true;
            return;
        }
        let words: Vec<_> = coverage[..n as usize]
            .iter()
            .map(|&a| (u32::from(a) << 24) | (color & 0xffffff))
            .collect();
        self.record(Rect::new(x, y, width, height), clip, 2, 0, Some(&words));
    }
    fn text(&mut self, mut x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        for ch in text.chars() {
            if i64::from(x) >= i64::from(clip.x) + i64::from(clip.w) {
                break;
            }
            if let Some(g) = get_raster(ch, FontWeight::Regular, RasterHeight::Size16) {
                let coverage: Vec<_> = g.rows().flat_map(|r| r.iter().copied()).collect();
                self.mask(
                    x,
                    y,
                    g.width() as u32,
                    g.height() as u32,
                    &coverage,
                    color,
                    clip,
                );
            } else {
                notdef_box(self, x, y, color, clip);
            }
            x = x.saturating_add(char_w());
        }
    }
}
fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn init_buffer(
    device: &wgpu::Device,
    contents: &[u8],
    usage: wgpu::BufferUsages,
    stages: &mut Stages,
) -> wgpu::Buffer {
    // Same mapped-at-creation staging path as DeviceExt::create_buffer_init.
    let started = Instant::now();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: contents.len().max(4).next_multiple_of(4) as u64,
        usage,
        mapped_at_creation: true,
    });
    stages.resources_ns += started.elapsed().as_nanos();
    let started = Instant::now();
    buffer
        .get_mapped_range_mut(..)
        .expect("new buffer mapping")
        .slice(..contents.len())
        .copy_from_slice(contents);
    stages.upload_fill_ns += started.elapsed().as_nanos();
    let started = Instant::now();
    buffer.unmap();
    stages.unmap_ns += started.elapsed().as_nanos();
    buffer
}

pub(super) fn batch_end(draws: &[[u32; 12]], first: usize) -> usize {
    let mut end = first;
    let mut work = 0;
    while end < draws.len() && end - first < 64 {
        let d = draws[end];
        if work + d[2] * d[3] > 1024 * 1024 {
            break;
        }
        work += d[2] * d[3];
        end += 1;
    }
    end
}

pub struct Renderer {
    pub(super) gpu: Gpu,
    pub(super) pipeline: wgpu::ComputePipeline,
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) output: wgpu::Buffer,
    pub(super) readback: wgpu::Buffer,
    pub(super) width: u32,
    pub(super) height: u32,
    pub max_submission_ns: u128,
    pub stages: Stages,
}
impl Renderer {
    pub fn new(gpu: Gpu, width: u32, height: u32) -> Result<Self> {
        Frame::new(width, height)?;
        let size = u64::from(width) * u64::from(height) * 4;
        ensure!(
            size <= u64::from(gpu.device.limits().max_storage_buffer_binding_size),
            "output storage limit"
        );
        let layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: wgpu::BufferSize::new(48),
                        },
                        count: None,
                    },
                ],
            });
        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
        let pl = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: Some(&pl),
                module: &shader,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
        let output = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            gpu,
            pipeline,
            layout,
            output,
            readback,
            width,
            height,
            max_submission_ns: 0,
            stages: Stages::default(),
        })
    }
    pub fn render(&mut self, frame: &Frame) -> Result<Vec<u32>> {
        let whole = Instant::now();
        self.stages = Stages::default();
        self.max_submission_ns = 0;
        let packed = Instant::now();
        frame.check()?;
        ensure!(
            (frame.width, frame.height) == (self.width, self.height),
            "frame dimensions changed"
        );
        let device = &self.gpu.device;
        let packed_source = bytes(if frame.words.is_empty() {
            &[0]
        } else {
            &frame.words
        });
        ensure!(
            packed_source.len() as u64
                <= u64::from(device.limits().max_storage_buffer_binding_size),
            "snapshot storage limit"
        );
        let stride =
            48u32.next_multiple_of(device.limits().min_uniform_buffer_offset_alignment) as usize;
        let mut params = vec![0; stride * frame.draws.len().max(1)];
        for (i, d) in frame.draws.iter().enumerate() {
            params[i * stride..i * stride + 48].copy_from_slice(&bytes(d));
        }
        self.stages.pack_ns += packed.elapsed().as_nanos();
        self.stages.upload_bytes = (packed_source.len() + params.len()) as u64;
        let params_bytes = params;
        let source = init_buffer(
            device,
            &packed_source,
            wgpu::BufferUsages::STORAGE,
            &mut self.stages,
        );
        let params = init_buffer(
            device,
            &params_bytes,
            wgpu::BufferUsages::UNIFORM,
            &mut self.stages,
        );
        let resource_started = Instant::now();
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: source.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &params,
                        offset: 0,
                        size: wgpu::BufferSize::new(48),
                    }),
                },
            ],
        });
        self.stages.resources_ns += resource_started.elapsed().as_nanos();
        let mut first = 0;
        while first < frame.draws.len() {
            let end = batch_end(&frame.draws, first);
            let encoded = Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            for i in first..end {
                // Separate passes give overlapping draws a storage dependency.
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bindings, &[(i * stride) as u32]);
                let d = frame.draws[i];
                pass.dispatch_workgroups(d[2].div_ceil(8), d[3].div_ceil(8), 1);
            }
            self.stages.encode_ns += encoded.elapsed().as_nanos();
            self.stages.dispatches += (end - first) as u64;
            let maximum = Instant::now();
            let finished = Instant::now();
            let command = encoder.finish();
            self.stages.finish_ns += finished.elapsed().as_nanos();
            let submitted = Instant::now();
            let index = self.gpu.queue.submit([command]);
            self.stages.submit_ns += submitted.elapsed().as_nanos();
            let waited = Instant::now();
            self.gpu.wait(index);
            self.stages.wait_ns += waited.elapsed().as_nanos();
            self.stages.submissions += 1;
            self.max_submission_ns = self.max_submission_ns.max(maximum.elapsed().as_nanos());
            first = end;
        }
        let size = u64::from(self.width) * u64::from(self.height) * 4;
        let encoded = Instant::now();
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.readback, 0, size);
        self.stages.encode_ns += encoded.elapsed().as_nanos();
        self.stages.readback_bytes = size;
        let started = Instant::now();
        let finished = Instant::now();
        let command = encoder.finish();
        self.stages.finish_ns += finished.elapsed().as_nanos();
        let submitted = Instant::now();
        let submission = self.gpu.queue.submit([command]);
        self.stages.submit_ns += submitted.elapsed().as_nanos();
        self.stages.submissions += 1;
        let mapped = Instant::now();
        let (send, recv) = std::sync::mpsc::channel();
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = send.send(r);
            });
        self.stages.map_ns += mapped.elapsed().as_nanos();
        let waited = Instant::now();
        self.gpu.wait(submission);
        self.stages.wait_ns += waited.elapsed().as_nanos();
        self.max_submission_ns = self.max_submission_ns.max(started.elapsed().as_nanos());
        let mapped = Instant::now();
        recv.recv_timeout(std::time::Duration::from_millis(500))??;
        let data = self.readback.slice(..).get_mapped_range()?;
        self.stages.map_ns += mapped.elapsed().as_nanos();
        let decoded = Instant::now();
        let result = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        self.stages.decode_ns += decoded.elapsed().as_nanos();
        let unmapped = Instant::now();
        drop(data);
        self.readback.unmap();
        self.stages.unmap_ns += unmapped.elapsed().as_nanos();
        let retired = Instant::now();
        drop(bindings);
        drop(params);
        drop(source);
        drop(params_bytes);
        drop(packed_source);
        self.stages.retire_ns += retired.elapsed().as_nanos();
        self.stages.max_submission_ns = self.max_submission_ns;
        self.stages.total_ns = whole.elapsed().as_nanos();
        Ok(result)
    }
}

#[cfg(test)]
pub(super) fn model_apply(f: &Frame, out: &mut [u32]) {
    f.check().unwrap();
    for d in &f.draws {
        for y in 0..d[3] {
            for x in 0..d[2] {
                let (px, py) = (d[0] + x, d[1] + y);
                let at = (py * f.width + px) as usize;
                let mode = d[7];
                let mut v = d[9];
                if mode == 1 || mode == 2 {
                    v = f.words[(d[4] + y * d[5] + x) as usize];
                }
                if mode == 3 && py % 4 == 0 && px % 4 == py % 8 / 4 * 2 {
                    v = 0x555d61;
                }
                if mode == 2 {
                    let a = v >> 24;
                    if a == 0 {
                        continue;
                    }
                    v = [0, 8, 16]
                        .into_iter()
                        .map(|s| {
                            ((((out[at] >> s) & 255) * (255 - a) + ((v >> s) & 255) * a) / 255) << s
                        })
                        .fold(0, |a, b| a | b);
                }
                out[at] = v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // CPU interpretation of the upload ABI, independent of Canvas's raster loops.
    // This tests recording, not actual GPU execution or its ordering guarantees.
    fn replay(f: &Frame) -> Vec<u32> {
        let mut out = vec![0; (f.width * f.height) as usize];
        super::model_apply(f, &mut out);
        out
    }
    fn scene(p: &mut impl Painter) {
        p.desktop(0x234567);
        p.fill(Rect::new(-3, 7, 27, 80), 0xffabcdef);
        let mut src = Canvas::new(70, 90).unwrap();
        for (i, v) in src.pixels_mut().iter_mut().enumerate() {
            *v = (i as u32).wrapping_mul(0x1234567);
        }
        p.blit(&src, -13, -3);
        // Destroy the source immediately: the recorder must own the snapshot.
        src.pixels_mut().fill(0);
        let alpha: Vec<_> = (0..=255).collect();
        p.mask(-5, 26, 32, 8, &alpha, 0xffa71b, Rect::new(2, 27, 27, 6));
        p.mask(0, 0, 32, 8, &alpha, 0x123456, p.bounds());
        p.text(-4, 17, "Text café 🦀", 0xff8844, Rect::new(3, 18, 59, 21));
        p.fill(Rect::new(i32::MIN, 0, u32::MAX, 1), 0xaaff11);
        p.fill(Rect::new(i32::MAX, i32::MAX, 1, 1), 0xffffff);
        p.mask(0, 0, 2, 2, &[255], 0xffffff, p.bounds());
    }
    #[test]
    fn recorded_pixels_match_canvas_after_clipping_alpha_text_and_source_drop() {
        for (w, h) in [(1, 1), (65, 137), (257, 17)] {
            let mut f = Frame::new(w, h).unwrap();
            let mut c = Canvas::new(w, h).unwrap();
            scene(&mut f);
            scene(&mut c);
            assert_eq!(replay(&f), c.pixels());
            f.reset();
            f.desktop(0x000102);
            c.desktop(0x000102);
            assert_eq!(replay(&f), c.pixels());
        }
    }
    #[test]
    fn every_alpha_uses_truncated_integer_channels_and_zero_preserves_high_byte() {
        let mut source = Canvas::new(256, 1).unwrap();
        source.pixels_mut().fill(0xa5123456);
        let alpha: Vec<_> = (0..=255).collect();
        let mut f = Frame::new(256, 1).unwrap();
        let mut c = Canvas::new(256, 1).unwrap();
        f.blit(&source, 0, 0);
        c.blit(&source, 0, 0);
        f.mask(0, 0, 256, 1, &alpha, 0xfedcba, f.bounds());
        let bounds = c.bounds();
        c.mask(0, 0, 256, 1, &alpha, 0xfedcba, bounds);
        assert_eq!(replay(&f), c.pixels());
        assert_eq!(replay(&f)[0], 0xa5123456);
    }
    #[test]
    fn server_scene_matches_independent_reference() {
        let mut server = oscar_desktop::server::Server::new(513, 337).unwrap();
        let mut reference = Canvas::new(513, 337).unwrap();
        let mut f = Frame::new(513, 337).unwrap();
        server.paint_reference(&mut reference);
        server.paint(&mut f).unwrap();
        assert_eq!(replay(&f), reference.pixels());
    }
    #[test]
    fn budgets_and_geometry_fail_closed_and_reset_recovers() {
        assert!(Frame::new(0, 1).is_err());
        assert!(Frame::new(4097, 1).is_err());
        let mut f = Frame::new(1, 1).unwrap();
        for _ in 0..=MAX_DRAWS {
            f.fill(f.bounds(), 1);
        }
        assert!(f.check().is_err());
        f.reset();
        f.fill(f.bounds(), 2);
        assert_eq!(replay(&f), [2]);
    }
    #[test]
    fn full_size_scenes_partition_into_bounded_ordered_submissions() {
        for (w, h) in [(1, 1), (4096, 4096), (513, 337), (4095, 4095)] {
            let mut frame = Frame::new(w, h).unwrap();
            for _ in 0..3 {
                frame.desktop(0x123456);
            }
            let mut first = 0;
            let mut visited = Vec::new();
            while first < frame.draws.len() {
                let end = batch_end(&frame.draws, first);
                assert!(end > first && end - first <= 64);
                assert!(
                    frame.draws[first..end]
                        .iter()
                        .map(|d| u64::from(d[2]) * u64::from(d[3]))
                        .sum::<u64>()
                        <= 1024 * 1024
                );
                for i in first..end {
                    let d = frame.draws[i];
                    assert!(d[2] <= 4096 && d[3] <= 64);
                    visited.push(i);
                }
                first = end;
            }
            assert_eq!(visited, (0..frame.draws.len()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn shader_parses_and_validates_without_a_gpu() {
        let module = naga::front::wgsl::parse_str(SHADER).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}
