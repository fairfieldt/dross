//! A small indexed, textured, depth-tested scene. The drawing uses public wgpu;
//! only adapter selection and native Memory import use Vulkan HAL interop.
use anyhow::{Result, ensure};
use wgpu::util::DeviceExt;

#[cfg(any(
    not(target_os = "dross"),
    target_arch = "x86_64",
    target_arch = "aarch64"
))]
mod gpu;
#[cfg(all(
    target_os = "dross",
    not(any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[path = "gpu_remote.rs"]
mod gpu;
#[cfg(any(
    not(target_os = "dross"),
    target_arch = "x86_64",
    target_arch = "aarch64"
))]
pub mod native;
#[cfg(all(
    target_os = "dross",
    not(any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[path = "native_remote.rs"]
pub mod native;
pub use gpu::{Backend, Gpu};
pub mod output;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub struct Renderer {
    pub device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    bindings: wgpu::BindGroup,
    params: wgpu::Buffer,
    indices: wgpu::Buffer,
    target: output::Output,
    native_import: bool,
    depth: wgpu::Texture,
    pub width: u32,
    pub height: u32,
}
impl Renderer {
    pub fn new(bus: Option<u32>) -> Result<Self> {
        Self::with_gpu(Gpu::new(Backend::Vulkan, bus)?)
    }
    pub fn new_backend(backend: Backend, bus: Option<u32>) -> Result<Self> {
        Self::with_gpu(Gpu::new(backend, bus)?)
    }
    pub fn with_gpu(gpu: Gpu) -> Result<Self> {
        let native_import = gpu.supports_native_import();
        let Gpu { device, queue, .. } = gpu;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("textured depth scene"),
            source: wgpu::ShaderSource::Wgsl(include_str!("scene.wgsl").into()),
        });
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene parameters"),
            contents: &[0; 16],
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("quadrants"),
            size: wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(2),
            },
            texture.size(),
        );
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("textured depth"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let view = texture.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let contents: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("quad indices"),
            contents: &contents,
            usage: wgpu::BufferUsages::INDEX,
        });
        let (target, depth) = Self::targets(&device, 480, 320)?;
        Ok(Self {
            device,
            queue,
            pipeline,
            bindings,
            params,
            indices,
            target,
            native_import,
            depth,
            width: 480,
            height: 320,
        })
    }
    fn targets(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(output::Output, wgpu::Texture)> {
        let target = output::Output::new(device, width, height)?;
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24Plus,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Ok((target, depth))
    }
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let (target, depth) = Self::targets(&self.device, width, height)?;
        (self.target, self.depth, self.width, self.height) = (target, depth, width, height);
        Ok(())
    }
    /// One bounded submission. The native destination is tightly packed even
    /// when window width doesn't meet wgpu's 256-byte texture-copy row alignment.
    pub fn render(&mut self, angle: f32, output: Option<&wgpu::Buffer>) -> Result<()> {
        let params: Vec<u8> = [angle, self.width as f32 / self.height as f32, 0., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        self.queue.write_buffer(&self.params, 0, &params);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let view = self.target.view();
        let depth = self.depth.create_view(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 16. / 255.,
                            g: 24. / 255.,
                            b: 32. / 255.,
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
            // Near quad first; the later cyan quad must fail depth in the overlap.
            pass.draw_indexed(0..6, 0, 0..2);
        }
        self.target.encode_copy(&mut encoder, output);
        let submission = self.queue.submit([encoder.finish()]);
        gpu::wait(&self.device, submission);
        Ok(())
    }
    pub fn readback(&self) -> Result<Vec<u32>> {
        self.target.readback(&self.device, &self.queue)
    }
    pub fn supports_native_import(&self) -> bool {
        self.native_import
    }
    /// Exact interior samples avoid rasterization edges. Together these detect
    /// channel/row errors, shader/texture failures and disabled/reversed depth.
    pub fn check(&self, pixels: &[u32]) -> Result<()> {
        ensure!(
            pixels.len() == (self.width * self.height) as usize,
            "pixel count"
        );
        let cx = self.width / 2;
        let cy = self.height / 2;
        let d = self.height / 8;
        for (x, y, color) in [
            (3, 3, 0x101820),
            (cx - d, cy - d, 0xff0000),
            (cx + d, cy - d, 0x00ff00),
            (cx - d, cy + d, 0x0000ff),
            (cx + d, cy + d, 0xffff00),
            (cx, cy - self.height * 3 / 8, 0x00ffff),
        ] {
            let actual = pixels[(y * self.width + x) as usize] & 0xffffff;
            ensure!(
                actual == color,
                "pixel ({x},{y}): {actual:06x} != {color:06x}"
            );
        }
        Ok(())
    }
}
