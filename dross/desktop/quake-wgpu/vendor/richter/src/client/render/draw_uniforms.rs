//! Bounded per-draw uniform storage replaces backend-specific push constants.
const BLOCK: u32 = 256;
const DRAWS: u32 = 8192;

struct DrawData {
    bytes: [u8; BLOCK as usize],
    snapshots: Vec<u8>,
}
impl DrawData {
    fn new() -> Self { Self { bytes: [0; BLOCK as usize], snapshots: Vec::new() } }
    fn reset(&mut self) { self.bytes.fill(0); self.snapshots.clear(); }
    fn update(&mut self, offset: u32, bytes: &[u8]) {
        self.bytes[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
    }
    fn snapshot(&mut self) -> u32 {
        assert!(self.snapshots.len() < (BLOCK * DRAWS) as usize, "Quake frame exceeds bounded draw storage");
        let offset = self.snapshots.len() as u32;
        self.snapshots.extend_from_slice(&self.bytes);
        offset
    }
}

pub struct DrawUniforms {
    pub buffer: wgpu::Buffer,
    data: DrawData,
}
impl DrawUniforms {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Quake draw uniforms"), size: (BLOCK * DRAWS) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            data: DrawData::new(),
        }
    }
    pub fn reset(&mut self) { self.data.reset(); }
    pub fn update(&mut self, offset: u32, bytes: &[u8]) { self.data.update(offset, bytes); }
    pub fn snapshot(&mut self) -> u32 { self.data.snapshot() }
    /// Called after recording all passes and before submitting their commands.
    /// Dynamic offsets still address an immutable snapshot for each draw.
    pub fn flush(&self, queue: &wgpu::Queue) {
        if !self.data.snapshots.is_empty() {
            queue.write_buffer(&self.buffer, 0, &self.data.snapshots);
        }
    }
    pub fn binding(&self) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.buffer, offset: 0, size: std::num::NonZeroU64::new(BLOCK as u64),
        })
    }
    pub const fn layout(binding: u32) -> wgpu::BindGroupLayoutEntry {
        wgpu::BindGroupLayoutEntry {
            binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true, min_binding_size: std::num::NonZeroU64::new(BLOCK as u64) },
            count: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_keep_retained_fields_and_previous_draws() {
        let mut data = DrawData::new();
        data.update(0, &[1, 2, 3, 4]);
        data.update(128, &[7, 8]);
        assert_eq!(data.snapshot(), 0);
        data.update(128, &[9, 10]);
        assert_eq!(data.snapshot(), BLOCK);
        assert_eq!(&data.snapshots[..4], &[1, 2, 3, 4]);
        assert_eq!(&data.snapshots[128..130], &[7, 8]);
        assert_eq!(&data.snapshots[256..260], &[1, 2, 3, 4]);
        assert_eq!(&data.snapshots[384..386], &[9, 10]);
        data.reset();
        assert!(data.snapshots.is_empty());
        assert_eq!(data.snapshot(), 0);
        assert!(data.snapshots.iter().all(|b| *b == 0));
    }
    #[test]
    #[should_panic(expected = "bounded draw storage")]
    fn draw_limit_remains_enforced() {
        let mut data = DrawData::new();
        for _ in 0..=DRAWS { data.snapshot(); }
    }
}
