//! Executes native graphics messages using the platform GPU backend.
#[cfg(target_os = "dross")]
#[path = "../../../wgpu/src/gpu.rs"]
pub mod gpu;
#[cfg(target_os = "dross")]
#[path = "../../../wgpu/src/native.rs"]
pub mod native;
#[cfg(not(target_os = "dross"))]
pub use oscar_wgpu::{native, Backend, Gpu};
#[cfg(target_os = "dross")]
pub use gpu::{Backend, Gpu};
use anyhow::{Result, anyhow, bail, ensure};
use dross_rt::owned::OwnedHandle;
use oscar_wgpu_wire::{self as wire, Command, Draw, Id, Request, Resource, Response};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
const BUDGET: u64 = 1 << 30;
struct Charge {
    used: Arc<AtomicU64>,
    bytes: u64,
}
impl Charge {
    fn new(used: &Arc<AtomicU64>, bytes: u64) -> Result<Self> {
        used.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            n.checked_add(bytes).filter(|&n| n <= BUDGET)
        })
        .map_err(|_| anyhow!("graphics allocation quota exceeded"))?;
        Ok(Self {
            used: used.clone(),
            bytes,
        })
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}
struct Entry {
    value: Value,
    _dependencies: Vec<Arc<Entry>>,
    _charge: Charge,
}
enum Value {
    Buffer {
        buffer: wgpu::Buffer,
        mapped: Mutex<Option<Range<u64>>>,
    },
    Texture(wgpu::Texture),
    View(wgpu::TextureView),
    Sampler(wgpu::Sampler),
    Shader(wgpu::ShaderModule),
    BindGroupLayout(wgpu::BindGroupLayout),
    BindGroup(wgpu::BindGroup),
    PipelineLayout(wgpu::PipelineLayout),
    Pipeline(wgpu::RenderPipeline),
    Commands(Mutex<Option<wgpu::CommandBuffer>>),
}
macro_rules! get {
    ($name:ident, $variant:ident, $ty:ty) => {
        fn $name(&self, id: Id) -> Result<&$ty> {
            match &self.entry(id)?.value {
                Value::$variant(value) => Ok(value),
                _ => bail!("graphics object {id} has the wrong type"),
            }
        }
    };
}
struct PendingWrite {
    _resource: Arc<Entry>,
    _staging: Charge,
}
struct Submission {
    serial: u64,
    index: wgpu::SubmissionIndex,
    _leases: Vec<Arc<Entry>>,
    _writes: Vec<PendingWrite>,
}
pub struct Service {
    device: wgpu::Device,
    queue: wgpu::Queue,
    info: wgpu::AdapterInfo,
    objects: HashMap<Id, Arc<Entry>>,
    last_id: u64,
    used: Arc<AtomicU64>,
    opened: bool,
    native_import: bool,
    submitted: u64,
    completed: u64,
    submissions: VecDeque<Submission>,
    pending_writes: Vec<PendingWrite>,
}
impl Service {
    fn completion_timeout(&self) -> Duration {
        // The CPU adapter's first local-game submission exceeded 500 ms in
        // results/native-quake/launcher-1. Hardware keeps its shorter bound.
        if self.info.device_type == wgpu::DeviceType::Cpu {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        }
    }
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        info: wgpu::AdapterInfo,
        native_import: bool,
    ) -> Self {
        Self {
            device,
            queue,
            info,
            objects: HashMap::new(),
            last_id: 0,
            used: Arc::new(AtomicU64::new(0)),
            opened: false,
            native_import,
            submitted: 0,
            completed: 0,
            submissions: VecDeque::new(),
            pending_writes: Vec::new(),
        }
    }
    fn entry(&self, id: Id) -> Result<&Arc<Entry>> {
        self.objects
            .get(&id)
            .ok_or_else(|| anyhow!("unknown graphics object {id}"))
    }
    get!(texture, Texture, wgpu::Texture);
    get!(view, View, wgpu::TextureView);
    get!(sampler, Sampler, wgpu::Sampler);
    get!(shader, Shader, wgpu::ShaderModule);
    get!(layout, BindGroupLayout, wgpu::BindGroupLayout);
    get!(bind_group, BindGroup, wgpu::BindGroup);
    get!(pipeline_layout, PipelineLayout, wgpu::PipelineLayout);
    get!(pipeline, Pipeline, wgpu::RenderPipeline);
    fn buffer(&self, id: Id) -> Result<&wgpu::Buffer> {
        match &self.entry(id)?.value {
            Value::Buffer { buffer, .. } => Ok(buffer),
            _ => bail!("graphics object {id} is not a buffer"),
        }
    }
    fn admit(&self, id: Id) -> Result<()> {
        ensure!(
            id > self.last_id && self.objects.len() < wire::MAX_OBJECTS,
            "invalid graphics object ID or object quota exceeded"
        );
        Ok(())
    }
    fn insert(
        &mut self,
        id: Id,
        value: Value,
        dependencies: Vec<Arc<Entry>>,
        charge: Charge,
    ) -> Result<()> {
        self.admit(id)?;
        self.last_id = id;
        self.objects.insert(
            id,
            Arc::new(Entry {
                value,
                _dependencies: dependencies,
                _charge: charge,
            }),
        );
        Ok(())
    }
    pub fn handle(
        &mut self,
        request: Request,
        attachment: Option<OwnedHandle>,
    ) -> Result<Response> {
        ensure!(
            attachment.is_none() || matches!(request, Request::Import { .. }),
            "unexpected graphics attachment"
        );
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = self.apply(request, attachment);
        if let Some(error) = pollster::block_on(scope.pop()) {
            bail!("graphics validation: {error}");
        }
        result
    }
    fn wait(&mut self, serial: Option<u64>) -> Result<()> {
        let serial = serial.unwrap_or(self.submitted);
        ensure!(serial <= self.submitted, "unknown graphics submission");
        if serial <= self.completed {
            return Ok(());
        }
        let index = self
            .submissions
            .iter()
            .find(|s| s.serial == serial)
            .ok_or_else(|| anyhow!("missing graphics submission"))?
            .index
            .clone();
        self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: Some(self.completion_timeout()),
        })?;
        self.completed = serial;
        while self.submissions.front().is_some_and(|s| s.serial <= serial) {
            self.submissions.pop_front();
        }
        Ok(())
    }
    fn apply(&mut self, request: Request, attachment: Option<OwnedHandle>) -> Result<Response> {
        if let Request::Open { features, limits } = request {
            ensure!(
                !self.opened
                    && self.device.features().contains(features)
                    && limits.check_limits(&self.device.limits()),
                "unsupported graphics device request"
            );
            self.opened = true;
            return Ok(Response::Open {
                info: self.info.clone(),
                native_import: self.native_import,
                features: self.device.features(),
                limits: self.device.limits(),
            });
        }
        ensure!(self.opened, "graphics connection is not open");
        match request {
            Request::Open { .. } => unreachable!(),
            Request::Create { id, resource } => self.create(id, resource)?,
            Request::Drop(id) => {
                ensure!(id > 0 && id <= self.last_id, "unknown graphics object");
                self.objects.remove(&id);
            }
            Request::Destroy(id) => match &self.entry(id)?.value {
                Value::Buffer { buffer, .. } => buffer.destroy(),
                Value::Texture(t) => t.destroy(),
                _ => bail!("graphics object cannot be destroyed"),
            },
            Request::PipelineBindGroupLayout {
                id,
                pipeline,
                index,
            } => {
                self.admit(id)?;
                ensure!(
                    index < self.device.limits().max_bind_groups,
                    "invalid graphics bind group index"
                );
                let charge = Charge::new(&self.used, 0)?;
                let layout = self.pipeline(pipeline)?.get_bind_group_layout(index);
                self.insert(
                    id,
                    Value::BindGroupLayout(layout),
                    vec![self.entry(pipeline)?.clone()],
                    charge,
                )?;
            }
            Request::WriteBuffer { id, offset, bytes } => {
                ensure!(
                    self.pending_writes.len() < wire::MAX_COMMANDS,
                    "graphics queued-write limit"
                );
                let resource = self.entry(id)?.clone();
                let staging = Charge::new(&self.used, bytes.len() as u64)?;
                self.queue.write_buffer(self.buffer(id)?, offset, &bytes);
                self.pending_writes.push(PendingWrite {
                    _resource: resource,
                    _staging: staging,
                });
            }
            Request::WriteTexture {
                texture,
                bytes,
                layout,
                size,
            } => {
                ensure!(
                    self.pending_writes.len() < wire::MAX_COMMANDS,
                    "graphics queued-write limit"
                );
                let resource = self.entry(texture.id)?.clone();
                let staging = Charge::new(&self.used, bytes.len() as u64)?;
                self.queue
                    .write_texture(self.texture_copy(&texture)?, &bytes, layout, size);
                self.pending_writes.push(PendingWrite {
                    _resource: resource,
                    _staging: staging,
                });
            }
            Request::MappedWrite { id, offset, bytes } => {
                let buffer = self.buffer(id)?;
                if !bytes.is_empty() {
                    buffer
                        .get_mapped_range_mut(
                            offset
                                ..offset
                                    .checked_add(bytes.len() as u64)
                                    .ok_or_else(|| anyhow!("mapped range overflow"))?,
                        )?
                        .copy_from_slice(&bytes);
                }
            }
            Request::Unmap(id) => {
                let entry = self.entry(id)?.clone();
                let Value::Buffer { buffer, mapped } = &entry.value else {
                    bail!("graphics object is not a buffer");
                };
                let mut mapped = mapped.lock().unwrap();
                if mapped.is_some() {
                    // Initial mapped writes can queue a GPU initialization copy.
                    ensure!(
                        self.pending_writes.len() < wire::MAX_COMMANDS,
                        "graphics queued-write limit"
                    );
                    let staging = Charge::new(&self.used, 0)?;
                    self.pending_writes.push(PendingWrite {
                        _resource: entry.clone(),
                        _staging: staging,
                    });
                }
                buffer.unmap();
                *mapped = None;
            }
            Request::ReadBuffer { id, offset, size } => {
                ensure!(size <= 8 << 20, "graphics mapped read limit exceeded");
                let end = offset
                    .checked_add(size)
                    .ok_or_else(|| anyhow!("mapped read overflow"))?;
                match &self.entry(id)?.value {
                    Value::Buffer { buffer, mapped } => {
                        let mut mapped = mapped.lock().unwrap();
                        if let Some(range) = mapped.as_ref() {
                            ensure!(
                                offset >= range.start && end <= range.end,
                                "mapped read outside current mapping"
                            );
                        } else {
                            let (send, receive) = std::sync::mpsc::channel();
                            buffer
                                .slice(offset..end)
                                .map_async(wgpu::MapMode::Read, move |r| {
                                    let _ = send.send(r);
                                });
                            self.device.poll(wgpu::PollType::Wait {
                                submission_index: None,
                                timeout: Some(self.completion_timeout()),
                            })?;
                            receive.recv_timeout(self.completion_timeout())??;
                            *mapped = Some(offset..end);
                        }
                        return Ok(Response::Bytes(
                            buffer.get_mapped_range(offset..end)?.to_vec(),
                        ));
                    }
                    _ => bail!("graphics object is not a buffer"),
                }
            }
            Request::Commands { id, commands } => {
                self.admit(id)?;
                let charge = Charge::new(&self.used, 0)?;
                let (commands, leases) = self.commands(commands)?;
                self.insert(
                    id,
                    Value::Commands(Mutex::new(Some(commands))),
                    leases,
                    charge,
                )?;
            }
            Request::Submit(ids) => {
                ensure!(ids.len() <= 64, "graphics submission command buffer limit");
                if self.submissions.len() >= 4 {
                    self.wait(self.submissions.front().map(|s| s.serial))?;
                }
                let mut leases = Vec::new();
                let mut buffers = Vec::new();
                for id in ids {
                    let entry = self.entry(id)?.clone();
                    let Value::Commands(commands) = &entry.value else {
                        bail!("graphics object is not a command buffer");
                    };
                    buffers.push(
                        commands
                            .lock()
                            .unwrap()
                            .take()
                            .ok_or_else(|| anyhow!("command buffer was already submitted"))?,
                    );
                    leases.push(entry);
                }
                let serial = self
                    .submitted
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("graphics submission IDs exhausted"))?;
                let index = self.queue.submit(buffers);
                self.submitted = serial;
                self.submissions.push_back(Submission {
                    serial: self.submitted,
                    index,
                    _leases: leases,
                    _writes: std::mem::take(&mut self.pending_writes),
                });
                return Ok(Response::Submitted(self.submitted));
            }
            Request::Wait { submission } => self.wait(submission)?,
            Request::Import {
                id,
                offset,
                bytes,
                width,
                height,
            } => {
                ensure!(self.native_import, "graphics Memory import is unavailable");
                ensure!(
                    bytes <= 64 << 20 && bytes > 0,
                    "invalid graphics import size"
                );
                let old = self.buffer(id)?;
                ensure!(
                    old.size() == bytes && old.usage() == wgpu::BufferUsages::COPY_DST,
                    "graphics import requires an output buffer"
                );
                let memory = attachment
                    .ok_or_else(|| anyhow!("missing graphics Memory"))?
                    .try_into_memory()
                    .map_err(|_| anyhow!("graphics attachment is not Memory"))?;
                let mapping = memory
                    .map(
                        offset,
                        bytes,
                        dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE,
                    )
                    .map_err(|e| anyhow!("graphics Memory map: {e:?}"))?;
                let buffer = unsafe {
                    native::import(
                        &self.device,
                        mapping.as_mut_ptr().unwrap(),
                        bytes,
                        width,
                        height,
                    )?
                };
                let charge = Charge::new(&self.used, bytes)?;
                self.objects.insert(
                    id,
                    Arc::new(Entry {
                        value: Value::Buffer {
                            buffer,
                            mapped: Mutex::new(None),
                        },
                        _dependencies: Vec::new(),
                        _charge: charge,
                    }),
                );
            }
        }
        Ok(Response::Done)
    }
    fn create(&mut self, id: Id, resource: Resource) -> Result<()> {
        self.admit(id)?;
        let cost = match &resource {
            Resource::Buffer(desc) => {
                ensure!(
                    desc.size <= wire::MAX_BUFFER,
                    "graphics buffer limit exceeded"
                );
                if desc.mapped_at_creation {
                    desc.size * 2
                } else {
                    desc.size
                }
            }
            Resource::Texture(desc) => {
                let (bw, bh) = desc.format.block_dimensions();
                let cost = u64::from(desc.size.width.div_ceil(bw))
                    .checked_mul(u64::from(desc.size.height.div_ceil(bh)))
                    .and_then(|n| n.checked_mul(u64::from(desc.size.depth_or_array_layers)))
                    .and_then(|n| n.checked_mul(u64::from(desc.sample_count)))
                    .and_then(|n| {
                        n.checked_mul(u64::from(desc.format.block_copy_size(None).unwrap_or(16)))
                    })
                    .and_then(|n| n.checked_mul(2))
                    .ok_or_else(|| anyhow!("graphics texture size overflow"))?;
                ensure!(cost <= 256 << 20, "graphics texture limit exceeded");
                cost
            }
            _ => 0,
        };
        let charge = Charge::new(&self.used, cost)?;
        let mut dependencies = Vec::new();
        let value = match resource {
            Resource::Buffer(desc) => Value::Buffer {
                buffer: self.device.create_buffer(&desc.map_label(|l| l.as_deref())),
                mapped: Mutex::new(desc.mapped_at_creation.then_some(0..desc.size)),
            },
            Resource::Texture(desc) => Value::Texture(
                self.device
                    .create_texture(&desc.map_label_and_view_formats(|l| l.as_deref(), |v| &v[..])),
            ),
            Resource::View { texture, desc } => {
                dependencies.push(self.entry(texture)?.clone());
                Value::View(
                    self.texture(texture)?
                        .create_view(&desc.map_label(|l| l.as_deref())),
                )
            }
            Resource::Sampler(desc) => Value::Sampler(
                self.device
                    .create_sampler(&desc.map_label(|l| l.as_deref())),
            ),
            Resource::Shader(source) => {
                let source = match source {
                    wire::Shader::Wgsl(s) => wgpu::ShaderSource::Wgsl(s.into()),
                    wire::Shader::SpirV(s) => wgpu::ShaderSource::SpirV(s.into()),
                };
                Value::Shader(
                    self.device
                        .create_shader_module(wgpu::ShaderModuleDescriptor {
                            label: None,
                            source,
                        }),
                )
            }
            Resource::BindGroupLayout(entries) => Value::BindGroupLayout(
                self.device
                    .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: None,
                        entries: &entries,
                    }),
            ),
            Resource::PipelineLayout {
                layouts,
                immediate_size,
            } => {
                ensure!(
                    layouts.len() <= self.device.limits().max_bind_groups as usize,
                    "too many graphics bind group layouts"
                );
                let layouts: Vec<_> = layouts
                    .iter()
                    .map(|id| {
                        id.map(|id| {
                            dependencies.push(self.entry(id)?.clone());
                            self.layout(id)
                        })
                        .transpose()
                    })
                    .collect::<Result<_>>()?;
                Value::PipelineLayout(self.device.create_pipeline_layout(
                    &wgpu::PipelineLayoutDescriptor {
                        label: None,
                        bind_group_layouts: &layouts,
                        immediate_size,
                    },
                ))
            }
            Resource::BindGroup { layout, entries } => {
                dependencies.push(self.entry(layout)?.clone());
                let entries: Vec<_> = entries
                    .iter()
                    .map(|b| {
                        let resource = match b.resource {
                            wire::BindingResource::Buffer { id, offset, size } => {
                                dependencies.push(self.entry(id)?.clone());
                                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: self.buffer(id)?,
                                    offset,
                                    size: size
                                        .map(|n| {
                                            std::num::NonZeroU64::new(n).ok_or_else(|| {
                                                anyhow!("zero graphics binding size")
                                            })
                                        })
                                        .transpose()?,
                                })
                            }
                            wire::BindingResource::TextureView(id) => {
                                dependencies.push(self.entry(id)?.clone());
                                wgpu::BindingResource::TextureView(self.view(id)?)
                            }
                            wire::BindingResource::Sampler(id) => {
                                dependencies.push(self.entry(id)?.clone());
                                wgpu::BindingResource::Sampler(self.sampler(id)?)
                            }
                        };
                        Ok::<_, anyhow::Error>(wgpu::BindGroupEntry {
                            binding: b.binding,
                            resource,
                        })
                    })
                    .collect::<Result<_>>()?;
                Value::BindGroup(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: self.layout(layout)?,
                    entries: &entries,
                }))
            }
            Resource::RenderPipeline(p) => {
                dependencies.push(self.entry(p.vertex.shader)?.clone());
                let buffers: Vec<_> = p
                    .buffers
                    .iter()
                    .map(|b| {
                        b.as_ref().map(|b| wgpu::VertexBufferLayout {
                            array_stride: b.array_stride,
                            step_mode: b.step_mode,
                            attributes: &b.attributes,
                        })
                    })
                    .collect();
                let vertex_constants: Vec<_> = p
                    .vertex
                    .constants
                    .iter()
                    .map(|(k, v)| (k.as_str(), *v))
                    .collect();
                let fragment_constants: Vec<_> = p.fragment.as_ref().map_or(Vec::new(), |f| {
                    f.constants.iter().map(|(k, v)| (k.as_str(), *v)).collect()
                });
                let fragment = p
                    .fragment
                    .as_ref()
                    .map(|f| {
                        dependencies.push(self.entry(f.shader)?.clone());
                        Ok::<_, anyhow::Error>(wgpu::FragmentState {
                            module: self.shader(f.shader)?,
                            entry_point: f.entry.as_deref(),
                            compilation_options: wgpu::PipelineCompilationOptions {
                                constants: &fragment_constants,
                                zero_initialize_workgroup_memory: f.zero_initialize,
                            },
                            targets: &p.targets,
                        })
                    })
                    .transpose()?;
                let layout = p
                    .layout
                    .map(|id| {
                        dependencies.push(self.entry(id)?.clone());
                        self.pipeline_layout(id)
                    })
                    .transpose()?;
                Value::Pipeline(
                    self.device
                        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                            label: None,
                            layout,
                            vertex: wgpu::VertexState {
                                module: self.shader(p.vertex.shader)?,
                                entry_point: p.vertex.entry.as_deref(),
                                compilation_options: wgpu::PipelineCompilationOptions {
                                    constants: &vertex_constants,
                                    zero_initialize_workgroup_memory: p.vertex.zero_initialize,
                                },
                                buffers: &buffers,
                            },
                            primitive: p.primitive,
                            depth_stencil: p.depth_stencil,
                            multisample: p.multisample,
                            fragment,
                            multiview_mask: p
                                .multiview_mask
                                .map(|n| {
                                    std::num::NonZeroU32::new(n)
                                        .ok_or_else(|| anyhow!("zero multiview mask"))
                                })
                                .transpose()?,
                            cache: None,
                        }),
                )
            }
        };
        self.insert(id, value, dependencies, charge)
    }
    fn texture_copy<'a>(
        &'a self,
        copy: &wire::TextureCopy,
    ) -> Result<wgpu::TexelCopyTextureInfo<'a>> {
        Ok::<_, anyhow::Error>(wgpu::TexelCopyTextureInfo {
            texture: self.texture(copy.id)?,
            mip_level: copy.mip_level,
            origin: copy.origin,
            aspect: copy.aspect,
        })
    }
    fn commands(&self, commands: Vec<Command>) -> Result<(wgpu::CommandBuffer, Vec<Arc<Entry>>)> {
        let total = commands
            .iter()
            .try_fold(0usize, |n, c| {
                n.checked_add(match c {
                    Command::Render { commands, .. } => commands.len() + 1,
                    _ => 1,
                })
            })
            .ok_or_else(|| anyhow!("graphics command count overflow"))?;
        ensure!(
            total <= wire::MAX_COMMANDS,
            "graphics command limit exceeded"
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut leases = Vec::new();
        let mut work = 0u64;
        for command in commands {
            let mut keep = |id| -> Result<()> {
                leases.push(self.entry(id)?.clone());
                Ok(())
            };
            match command {
                Command::CopyBuffer {
                    source,
                    source_offset,
                    destination,
                    destination_offset,
                    size,
                } => {
                    keep(source)?;
                    keep(destination)?;
                    encoder.copy_buffer_to_buffer(
                        self.buffer(source)?,
                        source_offset,
                        self.buffer(destination)?,
                        destination_offset,
                        size,
                    );
                }
                Command::BufferToTexture {
                    buffer,
                    layout,
                    texture,
                    size,
                } => {
                    keep(buffer)?;
                    keep(texture.id)?;
                    encoder.copy_buffer_to_texture(
                        wgpu::TexelCopyBufferInfo {
                            buffer: self.buffer(buffer)?,
                            layout,
                        },
                        self.texture_copy(&texture)?,
                        size,
                    );
                }
                Command::TextureToBuffer {
                    texture,
                    buffer,
                    layout,
                    size,
                } => {
                    keep(texture.id)?;
                    keep(buffer)?;
                    encoder.copy_texture_to_buffer(
                        self.texture_copy(&texture)?,
                        wgpu::TexelCopyBufferInfo {
                            buffer: self.buffer(buffer)?,
                            layout,
                        },
                        size,
                    );
                }
                Command::CopyTexture {
                    source,
                    destination,
                    size,
                } => {
                    keep(source.id)?;
                    keep(destination.id)?;
                    encoder.copy_texture_to_texture(
                        self.texture_copy(&source)?,
                        self.texture_copy(&destination)?,
                        size,
                    );
                }
                Command::ClearBuffer { id, offset, size } => {
                    keep(id)?;
                    encoder.clear_buffer(self.buffer(id)?, offset, size);
                }
                Command::Render { pass, commands } => {
                    let colors: Vec<_> = pass
                        .colors
                        .iter()
                        .map(|a| {
                            a.as_ref()
                                .map(|a| {
                                    keep(a.view)?;
                                    if let Some(id) = a.resolve {
                                        keep(id)?;
                                    }
                                    Ok::<_, anyhow::Error>(wgpu::RenderPassColorAttachment {
                                        view: self.view(a.view)?,
                                        depth_slice: a.depth_slice,
                                        resolve_target: a
                                            .resolve
                                            .map(|id| self.view(id))
                                            .transpose()?,
                                        ops: a.ops,
                                    })
                                })
                                .transpose()
                        })
                        .collect::<Result<_>>()?;
                    let depth = pass
                        .depth
                        .as_ref()
                        .map(|a| {
                            keep(a.view)?;
                            Ok::<_, anyhow::Error>(wgpu::RenderPassDepthStencilAttachment {
                                view: self.view(a.view)?,
                                depth_ops: a.depth,
                                stencil_ops: a.stencil,
                            })
                        })
                        .transpose()?;
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &colors,
                        depth_stencil_attachment: depth,
                        ..Default::default()
                    });
                    for command in commands {
                        match command {
                            Draw::Pipeline(id) => {
                                keep(id)?;
                                pass.set_pipeline(self.pipeline(id)?);
                            }
                            Draw::BindGroup { index, id, offsets } => {
                                if let Some(id) = id {
                                    keep(id)?;
                                }
                                pass.set_bind_group(
                                    index,
                                    id.map(|id| self.bind_group(id)).transpose()?,
                                    &offsets,
                                );
                            }
                            Draw::Index {
                                id,
                                format,
                                offset,
                                size,
                            } => {
                                keep(id)?;
                                let b = self.buffer(id)?;
                                let end = size
                                    .map(|n| {
                                        offset
                                            .checked_add(n)
                                            .ok_or_else(|| anyhow!("graphics index range overflow"))
                                    })
                                    .transpose()?
                                    .unwrap_or(b.size());
                                pass.set_index_buffer(b.slice(offset..end), format);
                            }
                            Draw::Vertex {
                                slot,
                                id,
                                offset,
                                size,
                            } => {
                                if let Some(id) = id {
                                    keep(id)?;
                                    let b = self.buffer(id)?;
                                    let end = size
                                        .map(|n| {
                                            offset.checked_add(n).ok_or_else(|| {
                                                anyhow!("graphics vertex range overflow")
                                            })
                                        })
                                        .transpose()?
                                        .unwrap_or(b.size());
                                    pass.set_vertex_buffer(slot, b.slice(offset..end));
                                } else {
                                    pass.set_vertex_buffer(slot, None);
                                }
                            }
                            Draw::Blend(color) => pass.set_blend_constant(color),
                            Draw::Scissor(x, y, w, h) => pass.set_scissor_rect(x, y, w, h),
                            Draw::Viewport(x, y, w, h, a, b) => pass.set_viewport(x, y, w, h, a, b),
                            Draw::Stencil(n) => pass.set_stencil_reference(n),
                            Draw::Draw {
                                vertices,
                                instances,
                            } => {
                                work = work
                                    .checked_add(
                                        u64::from(vertices.end.saturating_sub(vertices.start))
                                            * u64::from(
                                                instances.end.saturating_sub(instances.start),
                                            ),
                                    )
                                    .ok_or_else(|| anyhow!("graphics draw work overflow"))?;
                                ensure!(work <= 16 << 20, "graphics draw budget exceeded");
                                pass.draw(vertices, instances);
                            }
                            Draw::Indexed {
                                indices,
                                base_vertex,
                                instances,
                            } => {
                                work = work
                                    .checked_add(
                                        u64::from(indices.end.saturating_sub(indices.start))
                                            * u64::from(
                                                instances.end.saturating_sub(instances.start),
                                            ),
                                    )
                                    .ok_or_else(|| anyhow!("graphics draw work overflow"))?;
                                ensure!(work <= 16 << 20, "graphics draw budget exceeded");
                                pass.draw_indexed(indices, base_vertex, instances);
                            }
                            Draw::Marker(s) => pass.insert_debug_marker(&s),
                            Draw::PushDebug(s) => pass.push_debug_group(&s),
                            Draw::PopDebug => pass.pop_debug_group(),
                        }
                    }
                }
            }
        }
        Ok((encoder.finish(), leases))
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        // Poll the actual device even when our last recorded submission is
        // already complete: backend initialization may also have used the queue.
        if let Err(error) = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(self.completion_timeout()),
        }) {
            eprintln!(
                "graphics completion failed: {error}; retaining Memory aliases until system recovery"
            );
            loop { std::thread::park(); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quotas_remain_charged_until_submitted_dependencies_retire() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
            .expect("real GPU adapter required");
        let desc = wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits::downlevel_defaults(),
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let mut service = Service::new(device, queue, adapter.get_info(), false);
        service
            .handle(
                Request::Open {
                    features: desc.required_features,
                    limits: desc.required_limits,
                },
                None,
            )
            .unwrap();
        let buffer = |id, size, usage| Request::Create {
            id,
            resource: Resource::Buffer(wire::w::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            }),
        };
        assert!(
            service
                .handle(buffer(0, 64, wgpu::BufferUsages::COPY_DST), None)
                .is_err()
        );
        assert!(
            service
                .handle(
                    buffer(1, wire::MAX_BUFFER + 1, wgpu::BufferUsages::COPY_DST),
                    None
                )
                .is_err()
        );
        assert_eq!(service.used.load(Ordering::Acquire), 0);
        service
            .handle(buffer(1, 64, wgpu::BufferUsages::COPY_SRC), None)
            .unwrap();
        service
            .handle(buffer(2, 64, wgpu::BufferUsages::COPY_DST), None)
            .unwrap();
        service
            .handle(
                Request::Commands {
                    id: 3,
                    commands: vec![Command::CopyBuffer {
                        source: 1,
                        source_offset: 0,
                        destination: 2,
                        destination_offset: 0,
                        size: Some(64),
                    }],
                },
                None,
            )
            .unwrap();
        service.handle(Request::Drop(1), None).unwrap();
        service.handle(Request::Drop(2), None).unwrap();
        assert_eq!(service.used.load(Ordering::Acquire), 128);
        let Response::Submitted(serial) = service.handle(Request::Submit(vec![3]), None).unwrap()
        else {
            panic!("submission missing");
        };
        service.handle(Request::Drop(3), None).unwrap();
        assert!(service.objects.is_empty());
        assert_eq!(service.used.load(Ordering::Acquire), 128);
        service
            .handle(
                Request::Wait {
                    submission: Some(serial),
                },
                None,
            )
            .unwrap();
        assert_eq!(service.used.load(Ordering::Acquire), 0);
        service
            .handle(buffer(4, 64, wgpu::BufferUsages::COPY_DST), None)
            .unwrap();
        service
            .handle(
                Request::WriteBuffer {
                    id: 4,
                    offset: 0,
                    bytes: vec![1; 4],
                },
                None,
            )
            .unwrap();
        service.handle(Request::Drop(4), None).unwrap();
        assert_eq!(service.used.load(Ordering::Acquire), 68);
        let Response::Submitted(queued) = service.handle(Request::Submit(vec![]), None).unwrap()
        else {
            panic!("queued write submission missing");
        };
        assert_eq!(service.used.load(Ordering::Acquire), 68);
        service
            .handle(
                Request::Wait {
                    submission: Some(queued),
                },
                None,
            )
            .unwrap();
        assert_eq!(service.used.load(Ordering::Acquire), 0);
        service
            .handle(
                Request::Create {
                    id: 5,
                    resource: Resource::Buffer(wire::w::BufferDescriptor {
                        label: None,
                        size: 64,
                        usage: wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: true,
                    }),
                },
                None,
            )
            .unwrap();
        service
            .handle(
                Request::MappedWrite {
                    id: 5,
                    offset: 0,
                    bytes: vec![2; 64],
                },
                None,
            )
            .unwrap();
        service.handle(Request::Unmap(5), None).unwrap();
        service.handle(Request::Drop(5), None).unwrap();
        assert_eq!(service.used.load(Ordering::Acquire), 128);
        let Response::Submitted(initialized) =
            service.handle(Request::Submit(vec![]), None).unwrap()
        else {
            panic!("initial upload submission missing");
        };
        service
            .handle(
                Request::Wait {
                    submission: Some(initialized),
                },
                None,
            )
            .unwrap();
        assert_eq!(service.used.load(Ordering::Acquire), 0);
        assert!(
            service
                .handle(
                    Request::Wait {
                        submission: Some(service.submitted + 1)
                    },
                    None
                )
                .is_err()
        );
    }
}
