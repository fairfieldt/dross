//! wgpu's public API backed by a delegated native graphics-service channel.
use anyhow::{Result, ensure};
use dross_rt::owned::OwnedHandle;
use oscar_wgpu_wire::{self as wire, Request, Resource, Response, transport, w};
use std::{
    fmt,
    ops::Range,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use wgpu::custom::*;
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap()
}
pub trait Rpc: fmt::Debug + Send + Sync + 'static {
    fn call(&self, request: Request, attachment: Option<OwnedHandle>) -> Result<Response>;
}
#[derive(Debug)]
struct NativeRpc(Mutex<transport::Connection>);
impl Rpc for NativeRpc {
    fn call(&self, request: Request, attachment: Option<OwnedHandle>) -> Result<Response> {
        lock(&self.0).call(&request, attachment)
    }
}
#[derive(Debug)]
struct Session {
    rpc: Arc<dyn Rpc>,
    next: AtomicU64,
    creation: Mutex<()>,
    info: wgpu::AdapterInfo,
    features: wgpu::Features,
    limits: wgpu::Limits,
    native_import: bool,
}
impl Session {
    fn check(&self, object: &Object) -> u64 {
        assert!(
            std::ptr::eq(self, object.session.as_ref()),
            "graphics objects belong to different devices"
        );
        object.id
    }
    fn id(&self) -> u64 {
        self.next
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("graphics IDs exhausted")
    }
    fn call(&self, request: Request) -> Response {
        self.rpc
            .call(request, None)
            .expect("native graphics service failed")
    }
    fn done(&self, request: Request) {
        assert!(
            matches!(self.call(request), Response::Done),
            "invalid graphics response"
        );
    }
    fn create(self: &Arc<Self>, resource: Resource) -> Arc<Object> {
        let _creation = lock(&self.creation);
        let id = self.id();
        self.done(Request::Create { id, resource });
        Arc::new(Object {
            id,
            session: self.clone(),
        })
    }
}
#[derive(Debug)]
struct Object {
    id: u64,
    session: Arc<Session>,
}
impl Drop for Object {
    fn drop(&mut self) {
        let _ = self.session.rpc.call(Request::Drop(self.id), None);
    }
}
#[derive(Debug, Clone)]
struct Device(Arc<Session>);
#[derive(Debug, Clone)]
struct Queue(Arc<Session>);
pub fn connect(
    endpoint: OwnedHandle,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue, wgpu::AdapterInfo)> {
    with_rpc(
        Arc::new(NativeRpc(Mutex::new(transport::Connection::new(endpoint)))),
        desc,
    )
}
pub fn with_rpc(
    rpc: Arc<dyn Rpc>,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue, wgpu::AdapterInfo)> {
    let Response::Open {
        info,
        features,
        limits,
        native_import,
    } = rpc.call(
        Request::Open {
            features: desc.required_features,
            limits: desc.required_limits.clone(),
        },
        None,
    )?
    else {
        anyhow::bail!("invalid graphics open response");
    };
    ensure!(
        features.contains(desc.required_features) && desc.required_limits.check_limits(&limits),
        "graphics service lacks required features/limits"
    );
    let session = Arc::new(Session {
        rpc,
        next: AtomicU64::new(1),
        creation: Mutex::new(()),
        info: info.clone(),
        features,
        limits,
        native_import,
    });
    Ok((
        wgpu::Device::from_custom(Device(session.clone())),
        wgpu::Queue::from_custom(Queue(session)),
        info,
    ))
}
macro_rules! object {
    ($name:ident, $interface:ident) => {
        #[derive(Debug)]
        struct $name(Arc<Object>);
        impl $interface for $name {}
    };
}
object!(BindGroupLayout, BindGroupLayoutInterface);
object!(BindGroup, BindGroupInterface);
object!(TextureView, TextureViewInterface);
object!(Sampler, SamplerInterface);
object!(PipelineLayout, PipelineLayoutInterface);
#[derive(Debug)]
struct Shader(Arc<Object>);
impl ShaderModuleInterface for Shader {
    fn get_compilation_info(&self) -> Pin<Box<dyn ShaderCompilationInfoFuture>> {
        panic!("shader compilation info is not supported by the native graphics service")
    }
}
#[derive(Debug)]
struct Pipeline(Arc<Object>);
impl RenderPipelineInterface for Pipeline {
    fn get_bind_group_layout(&self, index: u32) -> DispatchBindGroupLayout {
        let _creation = lock(&self.0.session.creation);
        let id = self.0.session.id();
        self.0.session.done(Request::PipelineBindGroupLayout {
            id,
            pipeline: self.0.id,
            index,
        });
        DispatchBindGroupLayout::custom(BindGroupLayout(Arc::new(Object {
            id,
            session: self.0.session.clone(),
        })))
    }
}
#[derive(Debug)]
struct Buffer {
    object: Arc<Object>,
    size: u64,
    mapping: Mutex<Option<wgpu::MapMode>>,
}
impl BufferInterface for Buffer {
    fn map_async(&self, mode: wgpu::MapMode, range: Range<u64>, callback: BufferMapCallback) {
        assert!(range.start <= range.end && range.end <= self.size);
        if mode == wgpu::MapMode::Read {
            // Complete read mapping synchronously. ReadBuffer waits for prior GPU
            // work; get_mapped_range fetches the mapped range owned by the service.
            let response = self.object.session.call(Request::ReadBuffer {
                id: self.object.id,
                offset: range.start,
                size: range.end - range.start,
            });
            assert!(matches!(response, Response::Bytes(_)));
        } else {
            panic!("post-creation MAP_WRITE is not supported by the native graphics service");
        }
        *lock(&self.mapping) = Some(mode);
        callback(Ok(()));
    }
    fn get_mapped_range(
        &self,
        range: Range<u64>,
    ) -> Result<DispatchBufferMappedRange, wgpu::MapRangeError> {
        assert!(range.start <= range.end && range.end <= self.size);
        let mode = lock(&self.mapping).expect("buffer is not mapped");
        let bytes = if mode == wgpu::MapMode::Read {
            let Response::Bytes(bytes) = self.object.session.call(Request::ReadBuffer {
                id: self.object.id,
                offset: range.start,
                size: range.end - range.start,
            }) else {
                panic!("invalid mapped read response");
            };
            bytes
        } else {
            vec![0; (range.end - range.start) as usize]
        };
        Ok(DispatchBufferMappedRange::custom(MappedRange {
            object: self.object.clone(),
            bytes,
            offset: range.start,
            write: mode == wgpu::MapMode::Write,
        }))
    }
    fn unmap(&self) {
        self.object.session.done(Request::Unmap(self.object.id));
        *lock(&self.mapping) = None;
    }
    fn destroy(&self) {
        self.object.session.done(Request::Destroy(self.object.id));
    }
}
#[derive(Debug)]
struct MappedRange {
    object: Arc<Object>,
    bytes: Vec<u8>,
    offset: u64,
    write: bool,
}
impl BufferMappedRangeInterface for MappedRange {
    fn len(&self) -> usize {
        self.bytes.len()
    }
    unsafe fn read_slice(&self) -> &[u8] {
        assert!(!self.write);
        &self.bytes
    }
    unsafe fn write_slice(&mut self) -> wgpu::WriteOnly<'_, [u8]> {
        assert!(self.write);
        (&mut self.bytes[..]).into()
    }
}
impl Drop for MappedRange {
    fn drop(&mut self) {
        if self.write {
            self.object.session.done(Request::MappedWrite {
                id: self.object.id,
                offset: self.offset,
                bytes: std::mem::take(&mut self.bytes),
            });
        }
    }
}
#[derive(Debug)]
struct Texture(Arc<Object>);
fn owned<T: serde::Serialize, U: serde::de::DeserializeOwned>(value: &T) -> U {
    serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
}
impl TextureInterface for Texture {
    fn create_view(&self, desc: &wgpu::TextureViewDescriptor<'_>) -> DispatchTextureView {
        DispatchTextureView::custom(TextureView(self.0.session.create(Resource::View {
            texture: self.0.id,
            desc: owned(desc),
        })))
    }
    fn destroy(&self) {
        self.0.session.done(Request::Destroy(self.0.id));
    }
}
fn buffer(buffer: &wgpu::Buffer) -> &Buffer {
    buffer
        .as_custom::<Buffer>()
        .expect("foreign graphics buffer")
}
fn texture(texture: &wgpu::Texture) -> &Texture {
    texture
        .as_custom::<Texture>()
        .expect("foreign graphics texture")
}
fn stage(stage: &wgpu::VertexState<'_>) -> wire::Stage {
    wire::Stage {
        shader: stage.module.as_custom::<Shader>().unwrap().0.id,
        entry: stage.entry_point.map(str::to_owned),
        constants: stage
            .compilation_options
            .constants
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
        zero_initialize: stage.compilation_options.zero_initialize_workgroup_memory,
    }
}

impl DeviceInterface for Device {
    fn features(&self) -> wgpu::Features {
        self.0.features
    }
    fn limits(&self) -> wgpu::Limits {
        self.0.limits.clone()
    }
    fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.0.info.clone()
    }
    fn create_shader_module(
        &self,
        desc: wgpu::ShaderModuleDescriptor<'_>,
        _: wgpu::ShaderRuntimeChecks,
    ) -> DispatchShaderModule {
        let source = match desc.source {
            wgpu::ShaderSource::Wgsl(s) => wire::Shader::Wgsl(s.into_owned()),
            wgpu::ShaderSource::SpirV(s) => wire::Shader::SpirV(s.into_owned()),
            _ => panic!("native graphics supports WGSL and SPIR-V shaders"),
        };
        DispatchShaderModule::custom(Shader(self.0.create(Resource::Shader(source))))
    }
    fn create_bind_group_layout(
        &self,
        desc: &wgpu::BindGroupLayoutDescriptor<'_>,
    ) -> DispatchBindGroupLayout {
        DispatchBindGroupLayout::custom(BindGroupLayout(
            self.0
                .create(Resource::BindGroupLayout(desc.entries.to_vec())),
        ))
    }
    fn create_pipeline_layout(
        &self,
        desc: &wgpu::PipelineLayoutDescriptor<'_>,
    ) -> DispatchPipelineLayout {
        let layouts = desc
            .bind_group_layouts
            .iter()
            .map(|layout| {
                layout.map(|layout| {
                    self.0
                        .check(&layout.as_custom::<BindGroupLayout>().unwrap().0)
                })
            })
            .collect();
        DispatchPipelineLayout::custom(PipelineLayout(self.0.create(Resource::PipelineLayout {
            layouts,
            immediate_size: desc.immediate_size,
        })))
    }
    fn create_bind_group(&self, desc: &wgpu::BindGroupDescriptor<'_>) -> DispatchBindGroup {
        let layout = self
            .0
            .check(&desc.layout.as_custom::<BindGroupLayout>().unwrap().0);
        let entries = desc
            .entries
            .iter()
            .map(|entry| wire::Binding {
                binding: entry.binding,
                resource: match entry.resource {
                    wgpu::BindingResource::Buffer(ref b) => wire::BindingResource::Buffer {
                        id: self.0.check(&buffer(b.buffer).object),
                        offset: b.offset,
                        size: b.size.map(|n| n.get()),
                    },
                    wgpu::BindingResource::TextureView(v) => wire::BindingResource::TextureView(
                        self.0.check(&v.as_custom::<TextureView>().unwrap().0),
                    ),
                    wgpu::BindingResource::Sampler(s) => wire::BindingResource::Sampler(
                        self.0.check(&s.as_custom::<Sampler>().unwrap().0),
                    ),
                    _ => panic!("native graphics binding arrays/external textures are unsupported"),
                },
            })
            .collect();
        DispatchBindGroup::custom(BindGroup(
            self.0.create(Resource::BindGroup { layout, entries }),
        ))
    }
    fn create_render_pipeline(
        &self,
        desc: &wgpu::RenderPipelineDescriptor<'_>,
    ) -> DispatchRenderPipeline {
        assert!(
            desc.cache.is_none(),
            "native graphics pipeline caches are unsupported"
        );
        self.0
            .check(&desc.vertex.module.as_custom::<Shader>().unwrap().0);
        let vertex = stage(&desc.vertex);
        let fragment = desc.fragment.as_ref().map(|f| {
            self.0.check(&f.module.as_custom::<Shader>().unwrap().0);
            wire::Stage {
                shader: f.module.as_custom::<Shader>().unwrap().0.id,
                entry: f.entry_point.map(str::to_owned),
                constants: f
                    .compilation_options
                    .constants
                    .iter()
                    .map(|(k, v)| (k.to_string(), *v))
                    .collect(),
                zero_initialize: f.compilation_options.zero_initialize_workgroup_memory,
            }
        });
        DispatchRenderPipeline::custom(Pipeline(
            self.0
                .create(Resource::RenderPipeline(wire::RenderPipeline {
                    layout: desc
                        .layout
                        .map(|p| self.0.check(&p.as_custom::<PipelineLayout>().unwrap().0)),
                    vertex,
                    buffers: desc
                        .vertex
                        .buffers
                        .iter()
                        .map(|b| {
                            b.as_ref().map(|b| wire::VertexBuffer {
                                array_stride: b.array_stride,
                                step_mode: b.step_mode,
                                attributes: b.attributes.to_vec(),
                            })
                        })
                        .collect(),
                    fragment,
                    targets: desc
                        .fragment
                        .as_ref()
                        .map_or(Vec::new(), |f| f.targets.to_vec()),
                    primitive: desc.primitive,
                    depth_stencil: desc.depth_stencil.clone(),
                    multisample: desc.multisample,
                    multiview_mask: desc.multiview_mask.map(|n| n.get()),
                })),
        ))
    }
    fn create_buffer(&self, desc: &wgpu::BufferDescriptor<'_>) -> DispatchBuffer {
        assert!(
            desc.size <= wire::MAX_BUFFER,
            "native graphics buffer limit"
        );
        DispatchBuffer::custom(Buffer {
            object: self.0.create(Resource::Buffer(owned(desc))),
            size: desc.size,
            mapping: Mutex::new(desc.mapped_at_creation.then_some(wgpu::MapMode::Write)),
        })
    }
    fn create_texture(&self, desc: &wgpu::TextureDescriptor<'_>) -> DispatchTexture {
        DispatchTexture::custom(Texture(self.0.create(Resource::Texture(owned(desc)))))
    }
    fn create_sampler(&self, desc: &wgpu::SamplerDescriptor<'_>) -> DispatchSampler {
        DispatchSampler::custom(Sampler(self.0.create(Resource::Sampler(owned(desc)))))
    }
    fn create_command_encoder(
        &self,
        _: &wgpu::CommandEncoderDescriptor<'_>,
    ) -> DispatchCommandEncoder {
        DispatchCommandEncoder::custom(Encoder {
            state: Arc::new(Mutex::new(Recording {
                session: self.0.clone(),
                commands: Vec::new(),
                leases: Vec::new(),
                pass: false,
                finished: false,
            })),
        })
    }
    fn poll(&self, poll: w::PollType<u64>) -> Result<wgpu::PollStatus, wgpu::PollError> {
        match poll {
            w::PollType::Wait {
                submission_index, ..
            } => {
                self.0.done(Request::Wait {
                    submission: submission_index,
                });
                Ok(wgpu::PollStatus::WaitSucceeded)
            }
            w::PollType::Poll => Ok(wgpu::PollStatus::Poll),
        }
    }
    fn destroy(&self) {
        self.0.done(Request::Wait { submission: None });
    }
    unsafe fn create_shader_module_passthrough(
        &self,
        _desc: &wgpu::ShaderModuleDescriptorPassthrough<'_>,
    ) -> DispatchShaderModule {
        panic!("native graphics operation create_shader_module_passthrough is unsupported")
    }
    fn create_mesh_pipeline(
        &self,
        _desc: &wgpu::MeshPipelineDescriptor<'_>,
    ) -> DispatchRenderPipeline {
        panic!("native graphics operation create_mesh_pipeline is unsupported")
    }
    fn create_compute_pipeline(
        &self,
        _desc: &wgpu::ComputePipelineDescriptor<'_>,
    ) -> DispatchComputePipeline {
        panic!("native graphics operation create_compute_pipeline is unsupported")
    }
    unsafe fn create_pipeline_cache(
        &self,
        _desc: &wgpu::PipelineCacheDescriptor<'_>,
    ) -> DispatchPipelineCache {
        panic!("native graphics operation create_pipeline_cache is unsupported")
    }
    fn create_external_texture(
        &self,
        _desc: &wgpu::ExternalTextureDescriptor<'_>,
        _planes: &[&wgpu::TextureView],
    ) -> DispatchExternalTexture {
        panic!("native graphics operation create_external_texture is unsupported")
    }
    fn create_blas(
        &self,
        _desc: &wgpu::CreateBlasDescriptor<'_>,
        _sizes: wgpu::BlasGeometrySizeDescriptors,
    ) -> (Option<u64>, DispatchBlas) {
        panic!("native graphics operation create_blas is unsupported")
    }
    fn create_tlas(&self, _desc: &wgpu::CreateTlasDescriptor<'_>) -> DispatchTlas {
        panic!("native graphics operation create_tlas is unsupported")
    }
    fn create_query_set(&self, _desc: &wgpu::QuerySetDescriptor<'_>) -> DispatchQuerySet {
        panic!("native graphics operation create_query_set is unsupported")
    }
    fn create_render_bundle_encoder(
        &self,
        _desc: &wgpu::RenderBundleEncoderDescriptor<'_>,
    ) -> DispatchRenderBundleEncoder {
        panic!("native graphics operation create_render_bundle_encoder is unsupported")
    }
    fn set_device_lost_callback(&self, _device_lost_callback: BoxDeviceLostCallback) {
        panic!("native graphics operation set_device_lost_callback is unsupported")
    }
    fn on_uncaptured_error(&self, _handler: Arc<dyn wgpu::UncapturedErrorHandler>) {
        panic!("native graphics operation on_uncaptured_error is unsupported")
    }
    fn push_error_scope(&self, _filter: wgpu::ErrorFilter) -> u32 {
        panic!("native graphics operation push_error_scope is unsupported")
    }
    fn pop_error_scope(&self, _index: u32) -> Pin<Box<dyn PopErrorScopeFuture>> {
        panic!("native graphics operation pop_error_scope is unsupported")
    }
    unsafe fn start_graphics_debugger_capture(&self) {
        panic!("native graphics operation start_graphics_debugger_capture is unsupported")
    }
    unsafe fn stop_graphics_debugger_capture(&self) {
        panic!("native graphics operation stop_graphics_debugger_capture is unsupported")
    }
    fn get_internal_counters(&self) -> wgpu::InternalCounters {
        panic!("native graphics operation get_internal_counters is unsupported")
    }
    fn generate_allocator_report(&self) -> Option<wgpu::AllocatorReport> {
        panic!("native graphics operation generate_allocator_report is unsupported")
    }
}
#[derive(Debug)]
struct Staging(Vec<u8>);
impl QueueWriteBufferInterface for Staging {
    fn len(&self) -> usize {
        self.0.len()
    }
    unsafe fn write_slice(&mut self) -> wgpu::WriteOnly<'_, [u8]> {
        (&mut self.0[..]).into()
    }
}
impl QueueInterface for Queue {
    fn write_buffer(&self, buffer: &DispatchBuffer, offset: u64, data: &[u8]) {
        let b = buffer.as_custom::<Buffer>().unwrap();
        let id = self.0.check(&b.object);
        assert!(
            offset
                .checked_add(data.len() as u64)
                .is_some_and(|end| end <= b.size)
        );
        self.0.done(Request::WriteBuffer {
            id,
            offset,
            bytes: data.to_vec(),
        });
    }
    fn create_staging_buffer(&self, size: wgpu::BufferSize) -> Option<DispatchQueueWriteBuffer> {
        (size.get() <= wire::MAX_BUFFER)
            .then(|| DispatchQueueWriteBuffer::custom(Staging(vec![0; size.get() as usize])))
    }
    fn validate_write_buffer(
        &self,
        buffer: &DispatchBuffer,
        offset: u64,
        size: wgpu::BufferSize,
    ) -> Option<()> {
        let b = buffer.as_custom::<Buffer>()?;
        self.0.check(&b.object);
        (offset.checked_add(size.get())? <= b.size).then_some(())
    }
    fn write_staging_buffer(
        &self,
        buffer: &DispatchBuffer,
        offset: u64,
        staging: &DispatchQueueWriteBuffer,
    ) {
        self.write_buffer(buffer, offset, &staging.as_custom::<Staging>().unwrap().0);
    }
    fn write_texture(
        &self,
        target: wgpu::TexelCopyTextureInfo<'_>,
        data: &[u8],
        layout: wgpu::TexelCopyBufferLayout,
        size: wgpu::Extent3d,
    ) {
        self.0.check(&texture(target.texture).0);
        self.0.done(Request::WriteTexture {
            texture: copy(target),
            bytes: data.to_vec(),
            layout,
            size,
        });
    }
    fn submit(&self, command_buffers: &mut dyn Iterator<Item = DispatchCommandBuffer>) -> u64 {
        let command_buffers: Vec<_> = command_buffers.collect();
        let ids = command_buffers
            .iter()
            .map(|b| self.0.check(&b.as_custom::<Commands>().unwrap().0))
            .collect();
        let Response::Submitted(id) = self.0.call(Request::Submit(ids)) else {
            panic!("invalid graphics submit response");
        };
        id
    }
    fn get_timestamp_period(&self) -> f32 {
        panic!("native graphics timestamps are unsupported")
    }
    fn on_submitted_work_done(&self, callback: BoxSubmittedWorkDoneCallback) {
        self.0.done(Request::Wait { submission: None });
        callback();
    }
    fn compact_blas(&self, _: &DispatchBlas) -> (Option<u64>, DispatchBlas) {
        panic!("native graphics ray tracing is unsupported")
    }
    fn present(&self, _: &DispatchSurfaceOutputDetail) {
        panic!("native graphics presents through Oscar windows")
    }
}
fn copy(texture: wgpu::TexelCopyTextureInfo<'_>) -> wire::TextureCopy {
    wire::TextureCopy {
        id: self::texture(texture.texture).0.id,
        mip_level: texture.mip_level,
        origin: texture.origin,
        aspect: texture.aspect,
    }
}
#[derive(Debug)]
struct Recording {
    session: Arc<Session>,
    commands: Vec<wire::Command>,
    leases: Vec<Arc<Object>>,
    pass: bool,
    finished: bool,
}
impl Recording {
    fn keep(&mut self, object: &Arc<Object>) -> u64 {
        let id = self.session.check(object);
        self.leases.push(object.clone());
        id
    }
    fn command(&mut self, command: wire::Command) {
        assert!(!self.pass && !self.finished && self.commands.len() < wire::MAX_COMMANDS);
        self.commands.push(command);
    }
}
#[derive(Debug)]
struct Encoder {
    state: Arc<Mutex<Recording>>,
}
#[derive(Debug)]
struct Commands(Arc<Object>);
impl CommandBufferInterface for Commands {}
#[derive(Debug)]
struct Pass {
    state: Arc<Mutex<Recording>>,
    pass: Option<wire::RenderPass>,
    commands: Vec<wire::Draw>,
}
impl Drop for Pass {
    fn drop(&mut self) {
        let mut r = lock(&self.state);
        assert!(r.pass && !r.finished);
        r.pass = false;
        r.command(wire::Command::Render {
            pass: self.pass.take().unwrap(),
            commands: std::mem::take(&mut self.commands),
        });
    }
}
impl Pass {
    fn draw(&mut self, draw: wire::Draw) {
        assert!(self.commands.len() < wire::MAX_COMMANDS);
        self.commands.push(draw);
    }
    fn keep(&self, object: &Arc<Object>) -> u64 {
        lock(&self.state).keep(object)
    }
}

impl CommandEncoderInterface for Encoder {
    fn copy_buffer_to_buffer(
        &self,
        source: &DispatchBuffer,
        source_offset: u64,
        destination: &DispatchBuffer,
        destination_offset: u64,
        size: Option<u64>,
    ) {
        let mut r = lock(&self.state);
        let source = r.keep(&source.as_custom::<Buffer>().unwrap().object);
        let destination = r.keep(&destination.as_custom::<Buffer>().unwrap().object);
        r.command(wire::Command::CopyBuffer {
            source,
            source_offset,
            destination,
            destination_offset,
            size,
        });
    }
    fn copy_buffer_to_texture(
        &self,
        source: wgpu::TexelCopyBufferInfo<'_>,
        destination: wgpu::TexelCopyTextureInfo<'_>,
        size: wgpu::Extent3d,
    ) {
        let mut r = lock(&self.state);
        let buffer = r.keep(&self::buffer(source.buffer).object);
        r.keep(&texture(destination.texture).0);
        r.command(wire::Command::BufferToTexture {
            buffer,
            layout: source.layout,
            texture: copy(destination),
            size,
        });
    }
    fn copy_texture_to_buffer(
        &self,
        source: wgpu::TexelCopyTextureInfo<'_>,
        destination: wgpu::TexelCopyBufferInfo<'_>,
        size: wgpu::Extent3d,
    ) {
        let mut r = lock(&self.state);
        let buffer = r.keep(&self::buffer(destination.buffer).object);
        r.keep(&texture(source.texture).0);
        r.command(wire::Command::TextureToBuffer {
            texture: copy(source),
            buffer,
            layout: destination.layout,
            size,
        });
    }
    fn copy_texture_to_texture(
        &self,
        source: wgpu::TexelCopyTextureInfo<'_>,
        destination: wgpu::TexelCopyTextureInfo<'_>,
        size: wgpu::Extent3d,
    ) {
        let mut r = lock(&self.state);
        r.keep(&texture(source.texture).0);
        r.keep(&texture(destination.texture).0);
        r.command(wire::Command::CopyTexture {
            source: copy(source),
            destination: copy(destination),
            size,
        });
    }
    fn clear_buffer(&self, buffer: &DispatchBuffer, offset: u64, size: Option<u64>) {
        let mut r = lock(&self.state);
        let id = r.keep(&buffer.as_custom::<Buffer>().unwrap().object);
        r.command(wire::Command::ClearBuffer { id, offset, size });
    }
    fn begin_render_pass(&self, desc: &wgpu::RenderPassDescriptor<'_>) -> DispatchRenderPass {
        assert!(
            desc.timestamp_writes.is_none()
                && desc.occlusion_query_set.is_none()
                && desc.multiview_mask.is_none(),
            "native graphics pass queries and multiview are unsupported"
        );
        let mut r = lock(&self.state);
        assert!(!r.pass && !r.finished);
        r.pass = true;
        let colors = desc
            .color_attachments
            .iter()
            .map(|a| {
                a.as_ref().map(|a| wire::ColorAttachment {
                    view: r.keep(&a.view.as_custom::<TextureView>().unwrap().0),
                    resolve: a
                        .resolve_target
                        .map(|v| r.keep(&v.as_custom::<TextureView>().unwrap().0)),
                    depth_slice: a.depth_slice,
                    ops: a.ops,
                })
            })
            .collect();
        let depth = desc
            .depth_stencil_attachment
            .as_ref()
            .map(|a| wire::DepthAttachment {
                view: r.keep(&a.view.as_custom::<TextureView>().unwrap().0),
                depth: a.depth_ops,
                stencil: a.stencil_ops,
            });
        DispatchRenderPass::custom(Pass {
            state: self.state.clone(),
            pass: Some(wire::RenderPass { colors, depth }),
            commands: Vec::new(),
        })
    }
    fn finish(&mut self) -> DispatchCommandBuffer {
        let mut r = lock(&self.state);
        assert!(!r.pass && !r.finished);
        r.finished = true;
        let session = r.session.clone();
        let _creation = lock(&session.creation);
        let id = r.session.id();
        let commands = std::mem::take(&mut r.commands);
        r.session.done(Request::Commands { id, commands });
        // The service's real command buffer now retains every referenced resource.
        r.leases.clear();
        DispatchCommandBuffer::custom(Commands(Arc::new(Object {
            id,
            session: r.session.clone(),
        })))
    }
    fn begin_compute_pass(&self, _desc: &wgpu::ComputePassDescriptor<'_>) -> DispatchComputePass {
        panic!("native graphics operation begin_compute_pass is unsupported")
    }
    fn clear_texture(
        &self,
        _texture: &DispatchTexture,
        _subresource_range: &wgpu::ImageSubresourceRange,
    ) {
        panic!("native graphics operation clear_texture is unsupported")
    }
    fn insert_debug_marker(&self, _label: &str) {
        panic!("native graphics operation insert_debug_marker is unsupported")
    }
    fn push_debug_group(&self, _label: &str) {
        panic!("native graphics operation push_debug_group is unsupported")
    }
    fn pop_debug_group(&self) {
        panic!("native graphics operation pop_debug_group is unsupported")
    }
    fn write_timestamp(&self, _query_set: &DispatchQuerySet, _query_index: u32) {
        panic!("native graphics operation write_timestamp is unsupported")
    }
    fn resolve_query_set(
        &self,
        _query_set: &DispatchQuerySet,
        _first_query: u32,
        _query_count: u32,
        _destination: &DispatchBuffer,
        _destination_offset: wgpu::BufferAddress,
    ) {
        panic!("native graphics operation resolve_query_set is unsupported")
    }
    fn mark_acceleration_structures_built<'a>(
        &self,
        _blas: &mut dyn Iterator<Item = &'a wgpu::Blas>,
        _tlas: &mut dyn Iterator<Item = &'a wgpu::Tlas>,
    ) {
        panic!("native graphics operation mark_acceleration_structures_built is unsupported")
    }
    fn build_acceleration_structures<'a>(
        &self,
        _blas: &mut dyn Iterator<Item = &'a wgpu::BlasBuildEntry<'a>>,
        _tlas: &mut dyn Iterator<Item = &'a wgpu::Tlas>,
    ) {
        panic!("native graphics operation build_acceleration_structures is unsupported")
    }
    fn transition_resources<'a>(
        &mut self,
        _buffer_transitions: &mut dyn Iterator<Item = w::BufferTransition<&'a DispatchBuffer>>,
        _texture_transitions: &mut dyn Iterator<Item = w::TextureTransition<&'a DispatchTexture>>,
    ) {
        panic!("native graphics operation transition_resources is unsupported")
    }
}

impl RenderPassInterface for Pass {
    fn set_pipeline(&mut self, pipeline: &DispatchRenderPipeline) {
        let id = self.keep(&pipeline.as_custom::<Pipeline>().unwrap().0);
        self.draw(wire::Draw::Pipeline(id));
    }
    fn set_bind_group(&mut self, index: u32, group: Option<&DispatchBindGroup>, offsets: &[u32]) {
        let id = group.map(|g| self.keep(&g.as_custom::<BindGroup>().unwrap().0));
        self.draw(wire::Draw::BindGroup {
            index,
            id,
            offsets: offsets.to_vec(),
        });
    }
    fn set_index_buffer(
        &mut self,
        buffer: &DispatchBuffer,
        format: wgpu::IndexFormat,
        offset: u64,
        size: Option<wgpu::BufferSize>,
    ) {
        let id = self.keep(&buffer.as_custom::<Buffer>().unwrap().object);
        self.draw(wire::Draw::Index {
            id,
            format,
            offset,
            size: size.map(|n| n.get()),
        });
    }
    fn set_vertex_buffer(
        &mut self,
        slot: u32,
        buffer: Option<&DispatchBuffer>,
        offset: u64,
        size: Option<wgpu::BufferSize>,
    ) {
        let id = buffer.map(|b| self.keep(&b.as_custom::<Buffer>().unwrap().object));
        self.draw(wire::Draw::Vertex {
            slot,
            id,
            offset,
            size: size.map(|n| n.get()),
        });
    }
    fn set_blend_constant(&mut self, color: wgpu::Color) {
        self.draw(wire::Draw::Blend(color));
    }
    fn set_scissor_rect(&mut self, x: u32, y: u32, width: u32, height: u32) {
        self.draw(wire::Draw::Scissor(x, y, width, height));
    }
    fn set_viewport(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        min_depth: f32,
        max_depth: f32,
    ) {
        self.draw(wire::Draw::Viewport(
            x, y, width, height, min_depth, max_depth,
        ));
    }
    fn set_stencil_reference(&mut self, reference: u32) {
        self.draw(wire::Draw::Stencil(reference));
    }
    fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        self.draw(wire::Draw::Draw {
            vertices,
            instances,
        });
    }
    fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
        self.draw(wire::Draw::Indexed {
            indices,
            base_vertex,
            instances,
        });
    }
    fn insert_debug_marker(&mut self, label: &str) {
        self.draw(wire::Draw::Marker(label.to_owned()));
    }
    fn push_debug_group(&mut self, label: &str) {
        self.draw(wire::Draw::PushDebug(label.to_owned()));
    }
    fn pop_debug_group(&mut self) {
        self.draw(wire::Draw::PopDebug);
    }
    fn set_immediates(&mut self, _offset: u32, _data: &[u8]) {
        panic!("native graphics operation set_immediates is unsupported")
    }
    fn draw_mesh_tasks(&mut self, _group_count_x: u32, _group_count_y: u32, _group_count_z: u32) {
        panic!("native graphics operation draw_mesh_tasks is unsupported")
    }
    fn draw_indirect(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
    ) {
        panic!("native graphics operation draw_indirect is unsupported")
    }
    fn draw_indexed_indirect(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
    ) {
        panic!("native graphics operation draw_indexed_indirect is unsupported")
    }
    fn draw_mesh_tasks_indirect(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
    ) {
        panic!("native graphics operation draw_mesh_tasks_indirect is unsupported")
    }
    fn multi_draw_indirect(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
        _count: u32,
    ) {
        panic!("native graphics operation multi_draw_indirect is unsupported")
    }
    fn multi_draw_indexed_indirect(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
        _count: u32,
    ) {
        panic!("native graphics operation multi_draw_indexed_indirect is unsupported")
    }
    fn multi_draw_indirect_count(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
        _count_buffer: &DispatchBuffer,
        _count_buffer_offset: wgpu::BufferAddress,
        _max_count: u32,
    ) {
        panic!("native graphics operation multi_draw_indirect_count is unsupported")
    }
    fn multi_draw_mesh_tasks_indirect(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
        _count: u32,
    ) {
        panic!("native graphics operation multi_draw_mesh_tasks_indirect is unsupported")
    }
    fn multi_draw_indexed_indirect_count(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
        _count_buffer: &DispatchBuffer,
        _count_buffer_offset: wgpu::BufferAddress,
        _max_count: u32,
    ) {
        panic!("native graphics operation multi_draw_indexed_indirect_count is unsupported")
    }
    fn multi_draw_mesh_tasks_indirect_count(
        &mut self,
        _indirect_buffer: &DispatchBuffer,
        _indirect_offset: wgpu::BufferAddress,
        _count_buffer: &DispatchBuffer,
        _count_buffer_offset: wgpu::BufferAddress,
        _max_count: u32,
    ) {
        panic!("native graphics operation multi_draw_mesh_tasks_indirect_count is unsupported")
    }
    fn write_timestamp(&mut self, _query_set: &DispatchQuerySet, _query_index: u32) {
        panic!("native graphics operation write_timestamp is unsupported")
    }
    fn begin_occlusion_query(&mut self, _query_index: u32) {
        panic!("native graphics operation begin_occlusion_query is unsupported")
    }
    fn end_occlusion_query(&mut self) {
        panic!("native graphics operation end_occlusion_query is unsupported")
    }
    fn begin_pipeline_statistics_query(
        &mut self,
        _query_set: &DispatchQuerySet,
        _query_index: u32,
    ) {
        panic!("native graphics operation begin_pipeline_statistics_query is unsupported")
    }
    fn end_pipeline_statistics_query(&mut self) {
        panic!("native graphics operation end_pipeline_statistics_query is unsupported")
    }
    fn execute_bundles(
        &mut self,
        _render_bundles: &mut dyn Iterator<Item = &DispatchRenderBundle>,
    ) {
        panic!("native graphics operation execute_bundles is unsupported")
    }
}
/// Import the native window mapping into this connection's hosted GPU backend.
///
/// # Safety
/// `pointer..pointer+bytes` must be writable native Memory. Present only after
/// waiting for submitted GPU work; the service retains a separate Memory alias.
pub unsafe fn import(
    device: &wgpu::Device,
    pointer: *mut u8,
    bytes: u64,
    width: u32,
    height: u32,
) -> Result<wgpu::Buffer> {
    let session = &device
        .as_custom::<Device>()
        .ok_or_else(|| anyhow::anyhow!("not a native graphics device"))?
        .0;
    ensure!(
        session.native_import,
        "graphics service does not support Memory import"
    );
    ensure!(
        width > 0 && height > 0 && bytes >= width as u64 * height as u64 * 4 && bytes <= 64 << 20,
        "invalid native output size"
    );
    let (memory, offset, remaining) = dross_rt::sys::vm_memory(pointer as u64)
        .map_err(|e| anyhow::anyhow!("native Memory authority: {e:?}"))?;
    let memory = unsafe { OwnedHandle::from_raw(memory) };
    ensure!(remaining >= bytes, "short native output mapping");
    // wgpu creates the public Buffer and its size/usage bookkeeping. Replace
    // its private server allocation immediately, before exposing the handle.
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Oscar shared window"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let id = self::buffer(&buffer).object.id;
    ensure!(
        matches!(
            session.rpc.call(
                Request::Import {
                    id,
                    offset,
                    bytes,
                    width,
                    height
                },
                Some(memory)
            )?,
            Response::Done
        ),
        "invalid graphics import response"
    );
    Ok(buffer)
}

pub fn supports_native_import(device: &wgpu::Device) -> bool {
    device
        .as_custom::<Device>()
        .is_some_and(|d| d.0.native_import)
}
