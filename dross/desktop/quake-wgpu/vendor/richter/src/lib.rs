// Copyright © 2018 Cormac O'Brien
//
// Permission is hereby granted, free of charge, to any person obtaining a copy of this software
// and associated documentation files (the "Software"), to deal in the Software without
// restriction, including without limitation the rights to use, copy, modify, merge, publish,
// distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all copies or
// substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
// BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
// NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
// DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

#![deny(unused_must_use)]
pub mod shaderc {
    include!(concat!(env!("OUT_DIR"),"/shaders.rs"));
    pub struct Compiler;
    pub enum ShaderKind { Vertex, Fragment }
    pub struct Artifact(Vec<u32>);
    impl Artifact {pub fn as_binary(&self)->&[u32]{&self.0}}
    impl Compiler {
      pub fn new()->Option<Self>{Some(Self)}
      pub fn compile_into_spirv(&mut self,_source:&str,_kind:ShaderKind,name:&str,_entry:&str,_options:Option<()>)->Result<Artifact,&'static str>{
        Ok(Artifact(binary(name).as_chunks::<4>().0.iter().map(|b|u32::from_le_bytes(*b)).collect()))
      }
    }
}


#[macro_use]
extern crate bitflags;
extern crate byteorder;
extern crate cgmath;
extern crate chrono;
#[macro_use]
extern crate failure;
#[macro_use]
extern crate lazy_static;
#[macro_use]
extern crate log;
extern crate num;
#[macro_use]
extern crate num_derive;
extern crate rand;
extern crate regex;
extern crate rodio;
#[cfg(not(target_os = "dross"))]
extern crate winit;
#[cfg(target_os = "dross")]
extern crate quake_events as winit;

pub mod client;
pub mod common;
pub mod server;
