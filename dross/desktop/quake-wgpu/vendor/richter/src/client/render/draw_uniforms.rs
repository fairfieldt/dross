//! Bounded per-draw uniform storage replaces backend-specific push constants.
const BLOCK:u32=256;
const DRAWS:u32=8192;
pub struct DrawUniforms{pub buffer:wgpu::Buffer,bytes:[u8;BLOCK as usize],next:u32}
impl DrawUniforms{
 pub fn new(device:&wgpu::Device)->Self{Self{buffer:device.create_buffer(&wgpu::BufferDescriptor{label:Some("Quake draw uniforms"),size:(BLOCK*DRAWS)as u64,usage:wgpu::BufferUsages::UNIFORM|wgpu::BufferUsages::COPY_DST,mapped_at_creation:false}),bytes:[0;BLOCK as usize],next:0}}
 pub fn reset(&mut self){self.next=0;self.bytes.fill(0);}
 pub fn update(&mut self,offset:u32,bytes:&[u8]){self.bytes[offset as usize..offset as usize+bytes.len()].copy_from_slice(bytes);}
 pub fn upload(&mut self,queue:&wgpu::Queue)->u32{assert!(self.next<DRAWS,"Quake frame exceeds bounded draw storage");let offset=self.next*BLOCK;queue.write_buffer(&self.buffer,offset as u64,&self.bytes);self.next+=1;offset}
 pub fn binding(&self)->wgpu::BindingResource<'_>{wgpu::BindingResource::Buffer(wgpu::BufferBinding{buffer:&self.buffer,offset:0,size:std::num::NonZeroU64::new(BLOCK as u64)})}
 pub const fn layout(binding:u32)->wgpu::BindGroupLayoutEntry{wgpu::BindGroupLayoutEntry{binding,visibility:wgpu::ShaderStages::VERTEX_FRAGMENT,ty:wgpu::BindingType::Buffer{ty:wgpu::BufferBindingType::Uniform,has_dynamic_offset:true,min_binding_size:std::num::NonZeroU64::new(BLOCK as u64)},count:None}}
}
