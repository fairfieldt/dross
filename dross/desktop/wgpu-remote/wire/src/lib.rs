//! Versioned native graphics messages. Object identities are local to one connection.
use serde::{Deserialize, Serialize};
pub use wgpu_types as w;
pub mod transport;
pub mod codec;
pub type Id = u64;
pub const MAX_BODY: usize = 32 << 20;
pub const MAX_OBJECTS: usize = 65536;
pub const MAX_BUFFER: u64 = 128 << 20;
pub const MAX_COMMANDS: usize = 65536;
#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Open {
        features: w::Features,
        limits: w::Limits,
    },
    Create {
        id: Id,
        resource: Resource,
    },
    Drop(Id),
    Destroy(Id),
    PipelineBindGroupLayout {
        id: Id,
        pipeline: Id,
        index: u32,
    },
    WriteBuffer {
        id: Id,
        offset: u64,
        bytes: Vec<u8>,
    },
    WriteTexture {
        texture: TextureCopy,
        bytes: Vec<u8>,
        layout: w::TexelCopyBufferLayout,
        size: w::Extent3d,
    },
    Commands {
        id: Id,
        commands: Vec<Command>,
    },
    Submit(Vec<Id>),
    Wait {
        submission: Option<u64>,
    },
    MappedWrite {
        id: Id,
        offset: u64,
        bytes: Vec<u8>,
    },
    Unmap(Id),
    ReadBuffer {
        id: Id,
        offset: u64,
        size: u64,
    },
    Import {
        id: Id,
        offset: u64,
        bytes: u64,
        width: u32,
        height: u32,
    },
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Done,
    Open {
        info: w::AdapterInfo,
        native_import: bool,
        features: w::Features,
        limits: w::Limits,
    },
    Submitted(u64),
    Bytes(Vec<u8>),
    Error(String),
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Shader {
    Wgsl(String),
    SpirV(Vec<u32>),
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Resource {
    Buffer(w::BufferDescriptor<Option<String>>),
    Texture(w::TextureDescriptor<Option<String>, Vec<w::TextureFormat>>),
    View {
        texture: Id,
        desc: w::TextureViewDescriptor<Option<String>>,
    },
    Sampler(w::SamplerDescriptor<Option<String>>),
    Shader(Shader),
    BindGroupLayout(Vec<w::BindGroupLayoutEntry>),
    PipelineLayout {
        layouts: Vec<Option<Id>>,
        immediate_size: u32,
    },
    BindGroup {
        layout: Id,
        entries: Vec<Binding>,
    },
    RenderPipeline(RenderPipeline),
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Binding {
    pub binding: u32,
    pub resource: BindingResource,
}
#[derive(Debug, Serialize, Deserialize)]
pub enum BindingResource {
    Buffer {
        id: Id,
        offset: u64,
        size: Option<u64>,
    },
    TextureView(Id),
    Sampler(Id),
}
#[derive(Debug, Serialize, Deserialize)]
pub struct VertexBuffer {
    pub array_stride: u64,
    pub step_mode: w::VertexStepMode,
    pub attributes: Vec<w::VertexAttribute>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Stage {
    pub shader: Id,
    pub entry: Option<String>,
    pub constants: Vec<(String, f64)>,
    pub zero_initialize: bool,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct RenderPipeline {
    pub layout: Option<Id>,
    pub vertex: Stage,
    pub buffers: Vec<Option<VertexBuffer>>,
    pub fragment: Option<Stage>,
    pub targets: Vec<Option<w::ColorTargetState>>,
    pub primitive: w::PrimitiveState,
    pub depth_stencil: Option<w::DepthStencilState>,
    pub multisample: w::MultisampleState,
    pub multiview_mask: Option<u32>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct TextureCopy {
    pub id: Id,
    pub mip_level: u32,
    pub origin: w::Origin3d,
    pub aspect: w::TextureAspect,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ColorAttachment {
    pub view: Id,
    pub resolve: Option<Id>,
    pub depth_slice: Option<u32>,
    pub ops: w::Operations<w::Color>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct DepthAttachment {
    pub view: Id,
    pub depth: Option<w::Operations<f32>>,
    pub stencil: Option<w::Operations<u32>>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct RenderPass {
    pub colors: Vec<Option<ColorAttachment>>,
    pub depth: Option<DepthAttachment>,
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Command {
    CopyBuffer {
        source: Id,
        source_offset: u64,
        destination: Id,
        destination_offset: u64,
        size: Option<u64>,
    },
    BufferToTexture {
        buffer: Id,
        layout: w::TexelCopyBufferLayout,
        texture: TextureCopy,
        size: w::Extent3d,
    },
    TextureToBuffer {
        texture: TextureCopy,
        buffer: Id,
        layout: w::TexelCopyBufferLayout,
        size: w::Extent3d,
    },
    CopyTexture {
        source: TextureCopy,
        destination: TextureCopy,
        size: w::Extent3d,
    },
    ClearBuffer {
        id: Id,
        offset: u64,
        size: Option<u64>,
    },
    Render {
        pass: RenderPass,
        commands: Vec<Draw>,
    },
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Draw {
    Pipeline(Id),
    BindGroup {
        index: u32,
        id: Option<Id>,
        offsets: Vec<u32>,
    },
    Index {
        id: Id,
        format: w::IndexFormat,
        offset: u64,
        size: Option<u64>,
    },
    Vertex {
        slot: u32,
        id: Option<Id>,
        offset: u64,
        size: Option<u64>,
    },
    Blend(w::Color),
    Scissor(u32, u32, u32, u32),
    Viewport(f32, f32, f32, f32, f32, f32),
    Stencil(u32),
    Draw {
        vertices: core::ops::Range<u32>,
        instances: core::ops::Range<u32>,
    },
    Indexed {
        indices: core::ops::Range<u32>,
        base_vertex: i32,
        instances: core::ops::Range<u32>,
    },
    Marker(String),
    PushDebug(String),
    PopDebug,
}
