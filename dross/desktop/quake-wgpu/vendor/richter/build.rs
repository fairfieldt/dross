use std::{env,fs,path::PathBuf,process::Command};
fn main(){
 let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());let mut generated=String::from("pub fn binary(name:&str)-> &'static [u8] { match name {\n");
 for entry in fs::read_dir("shaders").unwrap(){let path=entry.unwrap().path();let name=path.file_name().unwrap().to_str().unwrap();if !name.ends_with(".vert")&&!name.ends_with(".frag"){continue;}
 let dest=out.join(format!("{name}.spv"));assert!(Command::new("glslc").args(["--target-env=vulkan1.1","-O"]).arg(&path).arg("-o").arg(&dest).status().unwrap().success());
 generated.push_str(&format!("{name:?}=>include_bytes!({:?}),\n",dest));println!("cargo:rerun-if-changed={}",path.display());
 }generated.push_str("_=>panic!(\"unknown precompiled shader {name}\"),}}\n");fs::write(out.join("shaders.rs"),generated).unwrap();
}
