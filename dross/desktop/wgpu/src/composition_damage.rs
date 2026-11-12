//! Private damage experiment. Owned bounded buffers; no imported Memory or new GPU ABI.
use super::composition::{Frame, Renderer, Stages};
use anyhow::{Result, ensure};
use oscar_desktop::canvas::{Canvas, Rect};
use std::{
    ops::Range,
    time::{Duration, Instant},
};
const MAX_SPANS: usize = 8192;
const COPY_WORDS: usize = 1024 * 1024;
#[derive(Clone, Debug)]
pub struct Span {
    pub screen: Range<usize>,
    pub packed: usize,
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub spans: Vec<Span>,
    pub words: usize,
    pub fallback: bool,
}
impl Plan {
    pub fn new(damage: &[Rect], width: u32, height: u32) -> Result<Self> {
        ensure!(
            width > 0 && height > 0 && width <= 4096 && height <= 4096,
            "transfer dimensions"
        );
        let bounds = Rect::new(0, 0, width, height);
        let areas: Vec<_> = damage
            .iter()
            .map(|r| r.intersect(bounds))
            .filter(|r| r.w > 0 && r.h > 0)
            .collect();
        if areas.iter().map(|r| r.h as usize).sum::<usize>() > MAX_SPANS {
            return Ok(Self {
                spans: vec![Span {
                    screen: 0..width as usize * height as usize,
                    packed: 0,
                }],
                words: width as usize * height as usize,
                fallback: true,
            });
        }
        let mut ranges = Vec::<Range<usize>>::new();
        for r in areas {
            for y in r.y as usize..r.y as usize + r.h as usize {
                let start = y * width as usize + r.x as usize;
                ranges.push(start..start + r.w as usize);
            }
        }
        ranges.sort_unstable_by_key(|r| r.start);
        let mut merged = Vec::<Range<usize>>::new();
        for r in ranges {
            if let Some(last) = merged.last_mut() {
                if r.start <= last.end {
                    last.end = last.end.max(r.end);
                    continue;
                }
            }
            merged.push(r);
        }
        let mut words = 0;
        let spans = merged
            .into_iter()
            .map(|screen| {
                let packed = words;
                words += screen.len();
                Span { screen, packed }
            })
            .collect();
        Ok(Self {
            spans,
            words,
            fallback: false,
        })
    }
    pub fn full(width: u32, height: u32) -> Self {
        Self {
            spans: vec![Span {
                screen: 0..width as usize * height as usize,
                packed: 0,
            }],
            words: width as usize * height as usize,
            fallback: false,
        }
    }
    pub fn patch(&self, bytes: &[u8], pixels: &mut [u32]) -> Result<()> {
        ensure!(bytes.len() == self.words * 4, "completed patch byte count");
        for span in &self.spans {
            ensure!(span.screen.end <= pixels.len(), "patch bounds");
            for (i, out) in pixels[span.screen.clone()].iter_mut().enumerate() {
                let at = (span.packed + i) * 4;
                *out = u32::from_le_bytes(bytes[at..at + 4].try_into()?);
            }
        }
        Ok(())
    }
    fn copies(&self) -> Vec<(usize, usize, usize)> {
        let mut copies = Vec::new();
        for span in &self.spans {
            let mut offset = 0;
            while offset < span.screen.len() {
                let words = (span.screen.len() - offset).min(COPY_WORDS);
                copies.push((span.screen.start + offset, span.packed + offset, words));
                offset += words;
            }
        }
        copies
    }
}
struct Pool {
    gpu: wgpu::Buffer,
    staging: wgpu::Buffer,
    capacity: u64,
}
impl Pool {
    fn new(
        device: &wgpu::Device,
        need: u64,
        usage: wgpu::BufferUsages,
        limit: u64,
    ) -> Result<Self> {
        ensure!(need > 0 && need <= limit, "upload budget");
        let capacity = need.next_power_of_two().min(limit);
        let gpu = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: capacity,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: capacity,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: false,
        });
        Ok(Self {
            gpu,
            staging,
            capacity,
        })
    }
}
pub struct DamageRenderer {
    base: Renderer,
    source: Option<Pool>,
    params: Option<Pool>,
    bindings: Option<wgpu::BindGroup>,
    source_bytes: Vec<u8>,
    params_bytes: Vec<u8>,
    pub canvas: Canvas,
    pub stages: Stages,
    pub plan: Plan,
}
impl DamageRenderer {
    pub fn new(gpu: oscar_wgpu::Gpu, width: u32, height: u32) -> Result<Self> {
        let canvas = Canvas::new(width, height).map_err(|_| anyhow::anyhow!("retained output"))?;
        Ok(Self {
            base: Renderer::new(gpu, width, height)?,
            source: None,
            params: None,
            bindings: None,
            source_bytes: Vec::new(),
            params_bytes: Vec::new(),
            canvas,
            stages: Stages::default(),
            plan: Plan::full(width, height),
        })
    }
    // Called only between proved-complete frames. No host event gates GPU work.
    fn map(&self, buffer: &wgpu::Buffer, bytes: u64, mode: wgpu::MapMode) -> Result<()> {
        let (send, recv) = std::sync::mpsc::channel();
        buffer.slice(..bytes).map_async(mode, move |r| {
            let _ = send.send(r);
        });
        if let Err(e) = self.base.gpu.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_millis(500)),
        }) {
            #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
            {
                eprintln!("damage mapping uncertain: {e}; retaining resources");
                loop {
                    std::thread::park();
                }
            }
            #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
            {
                eprintln!("damage mapping uncertain: {e}; aborting before GPU resource teardown");
                std::process::abort();
            }
        }
        recv.recv_timeout(Duration::from_millis(500))??;
        Ok(())
    }
    fn finish(&mut self, encoder: wgpu::CommandEncoder, commands: &mut Vec<wgpu::CommandBuffer>) {
        let t = Instant::now();
        commands.push(encoder.finish());
        self.stages.finish_ns += t.elapsed().as_nanos();
    }
    /// One queue submission and one wait for a frame's command buffers. Each
    /// buffer keeps its bounded amount of work.
    fn submit(&mut self, commands: Vec<wgpu::CommandBuffer>) {
        let whole = Instant::now();
        let t = Instant::now();
        let index = self.base.gpu.queue.submit(commands);
        self.stages.submit_ns += t.elapsed().as_nanos();
        let t = Instant::now();
        self.base.gpu.wait(index);
        self.stages.wait_ns += t.elapsed().as_nanos();
        self.stages.submissions += 1;
        self.stages.max_submission_ns = self
            .stages
            .max_submission_ns
            .max(whole.elapsed().as_nanos());
    }
    fn read_mapped(&mut self, plan: &Plan) -> Result<()> {
        let mut commands = Vec::new();
        self.encode_reads(plan, &mut commands)?;
        #[cfg(feature = "private-submit-trace")]
        let _submission_trace = dross_submit_trace::submission(4);
        self.submit(commands);
        self.map_reads(plan)
    }
    fn encode_reads(&mut self, plan: &Plan, commands: &mut Vec<wgpu::CommandBuffer>) -> Result<()> {
        let copies = plan.copies();
        let mut first = 0;
        while first < copies.len() {
            let mut end = first;
            let mut work = 0;
            while end < copies.len() && end - first < 64 && work + copies[end].2 <= COPY_WORDS {
                work += copies[end].2;
                end += 1;
            }
            ensure!(end > first, "copy batch progress");
            let t = Instant::now();
            let mut encoder = self
                .base
                .gpu
                .device
                .create_command_encoder(&Default::default());
            for &(screen, packed, words) in &copies[first..end] {
                encoder.copy_buffer_to_buffer(
                    &self.base.output,
                    (screen * 4) as u64,
                    &self.base.readback,
                    (packed * 4) as u64,
                    (words * 4) as u64,
                );
            }
            self.stages.encode_ns += t.elapsed().as_nanos();
            self.finish(encoder, commands);
            first = end;
        }
        Ok(())
    }
    fn map_reads(&mut self, plan: &Plan) -> Result<()> {
        let bytes = plan.words * 4;
        self.stages.readback_bytes += bytes as u64;
        if bytes == 0 {
            return Ok(());
        }
        let t = Instant::now();
        self.map(&self.base.readback, bytes as u64, wgpu::MapMode::Read)?;
        self.stages.map_ns += t.elapsed().as_nanos();
        Ok(())
    }

    pub fn render(&mut self, frame: &Frame, damage: &[Rect]) -> Result<()> {
        let whole = Instant::now();
        self.stages = Stages::default();
        frame.check()?;
        ensure!(
            (frame.width, frame.height) == (self.base.width, self.base.height),
            "damage target geometry"
        );
        let plan = Plan::new(damage, frame.width, frame.height)?;
        ensure!(
            !frame.draws.is_empty() || plan.words == 0,
            "missing damage draws"
        );
        if plan.words == 0 {
            self.plan = plan;
            return Ok(());
        }
        let source_bytes = (frame.words.len().max(1) * 4) as u64;
        let stride = 48u32.next_multiple_of(
            self.base
                .gpu
                .device
                .limits()
                .min_uniform_buffer_offset_alignment,
        ) as usize;
        let params_bytes = (stride * frame.draws.len().max(1)) as u64;
        let source_limit = u64::from(
            self.base
                .gpu
                .device
                .limits()
                .max_storage_buffer_binding_size,
        )
        .min(super::composition::MAX_WORDS as u64 * 4);
        let params_limit = ((super::composition::MAX_DRAWS * stride) as u64)
            .min(self.base.gpu.device.limits().max_buffer_size)
            .min(u64::from(u32::MAX));
        let t = Instant::now();
        if self
            .source
            .as_ref()
            .is_none_or(|p| p.capacity < source_bytes)
        {
            self.bindings = None;
            self.source = Some(Pool::new(
                &self.base.gpu.device,
                source_bytes,
                wgpu::BufferUsages::STORAGE,
                source_limit,
            )?);
        }
        if self
            .params
            .as_ref()
            .is_none_or(|p| p.capacity < params_bytes)
        {
            self.bindings = None;
            self.params = Some(Pool::new(
                &self.base.gpu.device,
                params_bytes,
                wgpu::BufferUsages::UNIFORM,
                params_limit,
            )?);
        }
        if self.bindings.is_none() {
            self.bindings = Some(self.base.gpu.device.create_bind_group(
                &wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.base.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.source.as_ref().unwrap().gpu.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.base.output.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &self.params.as_ref().unwrap().gpu,
                                offset: 0,
                                size: wgpu::BufferSize::new(48),
                            }),
                        },
                    ],
                },
            ));
        }
        self.stages.resources_ns += t.elapsed().as_nanos();
        let t = Instant::now();
        self.source_bytes.resize(source_bytes as usize, 0);
        if frame.words.is_empty() {
            self.source_bytes.fill(0);
        } else {
            for (out, word) in self.source_bytes.chunks_exact_mut(4).zip(&frame.words) {
                out.copy_from_slice(&word.to_le_bytes());
            }
        }
        self.params_bytes.resize(params_bytes as usize, 0);
        self.params_bytes.fill(0);
        for (i, draw) in frame.draws.iter().enumerate() {
            for (j, word) in draw.iter().enumerate() {
                self.params_bytes[i * stride + j * 4..i * stride + j * 4 + 4]
                    .copy_from_slice(&word.to_le_bytes());
            }
        }
        self.stages.pack_ns += t.elapsed().as_nanos();
        let source = self.source.as_ref().unwrap();
        let params = self.params.as_ref().unwrap();
        let t = Instant::now();
        self.map(&source.staging, source_bytes, wgpu::MapMode::Write)?;
        self.map(&params.staging, params_bytes, wgpu::MapMode::Write)?;
        self.stages.map_ns += t.elapsed().as_nanos();
        let t = Instant::now();
        source
            .staging
            .slice(..source_bytes)
            .get_mapped_range_mut()?
            .slice(..source_bytes as usize)
            .copy_from_slice(&self.source_bytes);
        params
            .staging
            .slice(..params_bytes)
            .get_mapped_range_mut()?
            .slice(..params_bytes as usize)
            .copy_from_slice(&self.params_bytes);
        self.stages.upload_fill_ns += t.elapsed().as_nanos();
        let t = Instant::now();
        source.staging.unmap();
        params.staging.unmap();
        self.stages.unmap_ns += t.elapsed().as_nanos();
        self.stages.upload_bytes = source_bytes + params_bytes;
        // Bound upload copy command buffers too, including large first-frame
        // snapshots. The whole frame is one submission.
        let mut commands = Vec::new();
        for (which, bytes) in [(0, source_bytes), (1, params_bytes)] {
            let mut offset = 0;
            while offset < bytes {
                let size = (bytes - offset).min((COPY_WORDS * 4) as u64);
                let pool = if which == 0 {
                    self.source.as_ref().unwrap()
                } else {
                    self.params.as_ref().unwrap()
                };
                let t = Instant::now();
                let mut encoder = self
                    .base
                    .gpu
                    .device
                    .create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(&pool.staging, offset, &pool.gpu, offset, size);
                self.stages.encode_ns += t.elapsed().as_nanos();
                self.finish(encoder, &mut commands);
                offset += size;
            }
        }
        let mut first = 0;
        while first < frame.draws.len() {
            let end = super::composition::batch_end(&frame.draws, first);
            ensure!(end > first, "draw batch progress");
            let t = Instant::now();
            let mut encoder = self
                .base
                .gpu
                .device
                .create_command_encoder(&Default::default());
            for i in first..end {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.base.pipeline);
                pass.set_bind_group(0, self.bindings.as_ref().unwrap(), &[(i * stride) as u32]);
                let d = frame.draws[i];
                pass.dispatch_workgroups(d[2].div_ceil(8), d[3].div_ceil(8), 1);
            }
            self.stages.encode_ns += t.elapsed().as_nanos();
            self.stages.dispatches += (end - first) as u64;
            self.finish(encoder, &mut commands);
            first = end;
        }
        self.encode_reads(&plan, &mut commands)?;
        {
            #[cfg(feature = "private-submit-trace")]
            let _submission_trace = dross_submit_trace::submission(3);
            self.submit(commands);
        }
        self.map_reads(&plan)?;
        let t = Instant::now();
        let view = self
            .base
            .readback
            .slice(..(plan.words * 4) as u64)
            .get_mapped_range()?;
        plan.patch(&view, self.canvas.pixels_mut())?;
        self.stages.decode_ns += t.elapsed().as_nanos();
        let t = Instant::now();
        drop(view);
        self.base.readback.unmap();
        self.stages.unmap_ns += t.elapsed().as_nanos();
        self.plan = plan;
        self.stages.total_ns = whole.elapsed().as_nanos();
        Ok(())
    }
    /// Verification-only full audit catches GPU writes outside damage. It never
    /// repairs the retained CPU image and is excluded from timed cohorts.
    pub fn audit(&mut self) -> Result<Vec<u32>> {
        let plan = Plan::full(self.base.width, self.base.height);
        self.read_mapped(&plan)?;
        let view = self
            .base
            .readback
            .slice(..(plan.words * 4) as u64)
            .get_mapped_range()?;
        let result = view
            .as_chunks::<4>()
            .0
            .iter()
            .map(|v| u32::from_le_bytes(*v))
            .collect();
        drop(view);
        self.base.readback.unmap();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::cases;
    use super::super::composition::model_apply;
    use super::*;
    use oscar_desktop::server::{RetainedPaint, Server};
    #[test]
    fn clipped_overlapping_readback_spans_cover_exact_union_and_preserve_sentinels() {
        let damage = [
            Rect::new(-1, 1, 4, 3),
            Rect::new(2, 2, 4, 2),
            Rect::new(99, 0, 1, 1),
        ];
        let plan = Plan::new(&damage, 9, 6).unwrap();
        let gpu: Vec<u32> = (0..54).map(|i| 0xa5000000 | i).collect();
        let mut bytes = Vec::new();
        for span in &plan.spans {
            for p in &gpu[span.screen.clone()] {
                bytes.extend_from_slice(&p.to_le_bytes());
            }
        }
        let mut target = vec![0xdeadbeef; 54];
        plan.patch(&bytes, &mut target).unwrap();
        let mut count = 0;
        for y in 0..6 {
            for x in 0..9 {
                let hit = damage.iter().any(|r| r.contains(x, y));
                let at = (y * 9 + x) as usize;
                assert_eq!(
                    target[at],
                    if hit {
                        count += 1;
                        gpu[at]
                    } else {
                        0xdeadbeef
                    }
                );
            }
        }
        assert_eq!(plan.words, count);
        assert!(plan.patch(&bytes[..bytes.len() - 1], &mut target).is_err());
        assert!(Plan::new(&[], 0, 1).is_err());
        assert_eq!(Plan::new(&[], 9, 6).unwrap().words, 0);
    }
    #[test]
    fn sparse_span_union_matches_independent_point_coverage_for_odd_rows() {
        let mut seed = 7u32;
        for (w, h) in [(1, 1), (65, 17), (31, 9)] {
            for _ in 0..32 {
                let mut damage = Vec::new();
                for _ in 0..8 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let x = (seed % (w + 9)) as i32 - 4;
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let y = (seed % (h + 9)) as i32 - 4;
                    damage.push(Rect::new(x, y, (seed % 11) + 1, (seed % 7) + 1));
                }
                let plan = Plan::new(&damage, w, h).unwrap();
                assert!(!plan.fallback);
                let mut covered = vec![false; (w * h) as usize];
                for span in &plan.spans {
                    for i in span.screen.clone() {
                        assert!(!covered[i]);
                        covered[i] = true;
                    }
                }
                for y in 0..h {
                    for x in 0..w {
                        assert_eq!(
                            covered[(y * w + x) as usize],
                            damage.iter().any(|r| r.contains(x as i32, y as i32))
                        );
                    }
                }
                assert_eq!(covered.iter().filter(|&&v| v).count(), plan.words);
            }
        }
    }
    #[test]
    fn invalid_geometry_does_not_consume_damage_or_inherit_another_targets_cursor() {
        let mut server = Server::new(513, 337).unwrap();
        let mut token = RetainedPaint::default();
        let mut wrong = Frame::new(512, 337).unwrap();
        assert!(
            server
                .record_damage(&mut wrong, &mut token, Frame::set_clip)
                .is_err()
        );
        assert!(server.is_dirty());
        let mut frame = Frame::new(513, 337).unwrap();
        server
            .record_damage(&mut frame, &mut token, Frame::set_clip)
            .unwrap();
        assert!(token.is_current(&server));
        let mut other = RetainedPaint::default();
        frame.reset();
        server
            .record_damage(&mut frame, &mut other, Frame::set_clip)
            .unwrap();
        assert!(!token.is_current(&server));
        frame.reset();
        assert_eq!(
            server
                .record_damage(&mut frame, &mut token, Frame::set_clip)
                .unwrap(),
            [Rect::new(0, 0, 513, 337)]
        );
    }
    #[test]
    fn full_and_fallback_copies_remain_bounded_without_losing_pixels() {
        let full = Plan::full(4096, 4096);
        let copies = full.copies();
        assert!(copies.iter().all(|c| c.2 <= COPY_WORDS));
        assert_eq!(copies.iter().map(|c| c.2).sum::<usize>(), 4096 * 4096);
        let plan = Plan::new(&vec![Rect::new(0, 0, 1, 4096); 8], 4096, 4096).unwrap();
        assert!(plan.fallback);
        assert_eq!(plan.words, 4096 * 4096);
    }
    #[test]
    fn persistent_damage_scene_matches_cpu_through_resize_overlap_alpha_and_target_replacement() {
        for (w, h) in [(513, 337), (641, 359)] {
            let mut server = Server::new(w, h).unwrap();
            let mut input = cases::Cases::new(&mut server).unwrap();
            let mut oracle = Server::new(w, h).unwrap();
            let mut oracle_input = cases::Cases::new(&mut oracle).unwrap();
            let mut retained = RetainedPaint::default();
            let mut frame = Frame::new(w, h).unwrap();
            let mut gpu = vec![0; (w * h) as usize];
            let mut cpu = vec![0; (w * h) as usize];
            let mut small = false;
            for step in 0..24 {
                input.advance(&mut server, step).unwrap();
                oracle_input.advance(&mut oracle, step).unwrap();
                let (cpu_canvas, cpu_damage) = oracle.render_damage();
                let cpu_expected = cpu_canvas.pixels().to_vec();
                if step == 13 {
                    retained.invalidate();
                    gpu.fill(0xeeeeeeee);
                    cpu.fill(0xdddddddd);
                }
                if step == 15 {
                    server.render_damage();
                }
                let reference = cases::reference(&server);
                frame.reset();
                let rects = server
                    .record_damage(&mut frame, &mut retained, Frame::set_clip)
                    .unwrap();
                if [0, 13, 15].contains(&step) {
                    assert_eq!(rects, [Rect::new(0, 0, w, h)]);
                }
                if ![0, 13, 15].contains(&step) {
                    assert_eq!(rects, cpu_damage, "CPU damage semantics step {step}");
                }
                model_apply(&frame, &mut gpu);
                let plan = Plan::new(&rects, w, h).unwrap();
                let mut bytes = Vec::new();
                for span in &plan.spans {
                    for p in &gpu[span.screen.clone()] {
                        bytes.extend_from_slice(&p.to_le_bytes());
                    }
                }
                plan.patch(&bytes, &mut cpu).unwrap();
                assert_eq!(
                    gpu, cpu_expected,
                    "production CPU incremental pixels step {step}"
                );
                assert_eq!(gpu, reference.pixels(), "GPU model step {step}");
                assert_eq!(cpu, reference.pixels(), "readback step {step}");
                if step > 0 && plan.words < (w * h / 4) as usize {
                    small = true;
                }
            }
            assert!(small, "cell frames must avoid full-screen transfer");
            frame.reset();
            let rects = server
                .record_damage(&mut frame, &mut retained, Frame::set_clip)
                .unwrap();
            assert!(rects.is_empty());
            assert!(frame.draws.is_empty());
            // A distinct server/target with identical dimensions cannot inherit the cursor.
            let mut replacement = Server::new(w, h).unwrap();
            frame.reset();
            assert_eq!(
                replacement
                    .record_damage(&mut frame, &mut retained, Frame::set_clip)
                    .unwrap(),
                [Rect::new(0, 0, w, h)]
            );
        }
    }
}
