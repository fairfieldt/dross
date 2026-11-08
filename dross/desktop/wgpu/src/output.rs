//! Backend-neutral offscreen target and tight-row native presentation copies.
use anyhow::{Result, ensure};
use std::time::Duration;

pub struct Output {
    pub texture: wgpu::Texture,
    pub width: u32,
    pub height: u32,
    transfer: wgpu::Buffer,
    pitch: u32,
}
impl Output {
    pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Result<Self> {
        ensure!(
            width > 0
                && height > 0
                && width <= device.limits().max_texture_dimension_2d
                && height <= device.limits().max_texture_dimension_2d,
            "invalid output size"
        );
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Oscar output"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let pitch = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let transfer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oscar padded transfer"),
            size: pitch as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Ok(Self {
            texture,
            width,
            height,
            transfer,
            pitch,
        })
    }
    pub fn view(&self) -> wgpu::TextureView {
        self.texture.create_view(&Default::default())
    }
    /// Encode after rendering. An imported native destination is tightly packed;
    /// absent that destination, `readback` can retrieve checked BGRA pixels.
    pub fn encode_copy(&self, encoder: &mut wgpu::CommandEncoder, native: Option<&wgpu::Buffer>) {
        self.encode_source(encoder, &self.texture, native);
    }
    /// Copy an application's existing final BGRA target without another blit.
    pub fn encode_from_texture(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Texture,
        native: Option<&wgpu::Buffer>,
    ) -> Result<()> {
        ensure!(
            source.width() == self.width
                && source.height() == self.height
                && source.depth_or_array_layers() == 1
                && source.sample_count() == 1
                && matches!(
                    source.format(),
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
                )
                && source.usage().contains(wgpu::TextureUsages::COPY_SRC),
            "expected a matching single-sample BGRA COPY_SRC texture"
        );
        self.encode_source(encoder, source, native);
        Ok(())
    }
    fn encode_source(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Texture,
        native: Option<&wgpu::Buffer>,
    ) {
        encoder.copy_texture_to_buffer(
            source.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.transfer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.pitch),
                    rows_per_image: Some(self.height),
                },
            },
            source.size(),
        );
        if let Some(native) = native {
            for row in 0..self.height as u64 {
                encoder.copy_buffer_to_buffer(
                    &self.transfer,
                    row * self.pitch as u64,
                    native,
                    row * self.width as u64 * 4,
                    self.width as u64 * 4,
                );
            }
        }
    }
    pub fn readback(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Vec<u32>> {
        let size = self.pitch as u64 * self.height as u64;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Oscar readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.transfer, 0, &buffer, 0, size);
        let submission = queue.submit([encoder.finish()]);
        let (send, recv) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = send.send(result);
            });
        crate::gpu::wait(device, submission);
        recv.recv_timeout(Duration::from_millis(500))??;
        let data = buffer.slice(..).get_mapped_range()?;
        let mut pixels = Vec::with_capacity((self.width * self.height) as usize);
        for row in data.chunks_exact(self.pitch as usize) {
            pixels.extend(
                row[..self.width as usize * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| u32::from_le_bytes(*p)),
            );
        }
        drop(data);
        buffer.unmap();
        Ok(pixels)
    }
}
