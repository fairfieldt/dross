use std::{path::PathBuf,fs};
fn main(){
 let root=PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..").canonicalize().unwrap();
 let process=root.join("src/process.rs");let text=fs::read_to_string(&process).unwrap();
 let a=text.find("    pub(crate) fn pcie_initial_publish").unwrap();
 let b=a+text[a..].find("\n    pub fn is_dying").unwrap();
 let method=&text[a..b];
 let out=PathBuf::from(std::env::var("OUT_DIR").unwrap());
 fs::write(out.join("publication.rs"),format!("impl Process{{\n{method}\n}}\n")).unwrap();
 let baseline="365f9a444b894e7cd7fcd85b28c5b4c6e1a064ac";
 for name in ["core","config"]{
  let spec=format!("{baseline}:dross/kernel/src/platform/aarch64/pcie_dma/{name}.rs");
  let result=std::process::Command::new("git").args(["show",&spec]).current_dir(&root).output().unwrap();assert!(result.status.success(),"immutable365 source required");
  fs::write(out.join(format!("baseline-{name}.rs")),result.stdout).unwrap();
 }
 fs::write(out.join("baseline.rs"),format!("pub mod baseline{{#[path={:?}]pub mod config;#[path={:?}]pub mod policy;}}",out.join("baseline-config.rs"),out.join("baseline-core.rs"))).unwrap();
 println!("cargo:rerun-if-changed={}",process.display());
 let a64=root.join("src/platform/aarch64");
 // Couple the negative native-admission fixture to the actual carrier, not
 // another hand-written Boundary that merely happens to default to false.
 let native=a64.join("pcie_dma/native.rs");
 let native_text=fs::read_to_string(&native).unwrap();
 let boundary_start=native_text.find("struct Boundary;static BOUNDARY:Boundary=Boundary;").unwrap();
 let boundary_end=native_text.find("\nstatic GROUP:").unwrap();
 let view_start=native_text.find("pub struct View(owner::View<Native>);").unwrap();
 let view_end=native_text[view_start..].find("\npub struct Table").unwrap()+view_start;
 fs::write(out.join("native-surface.rs"),format!("{}\n{}\n",&native_text[boundary_start..boundary_end],&native_text[view_start..view_end])).unwrap();
 println!("cargo:rerun-if-changed={}",native.display());
 let syscall=root.join("src/syscall.rs");let syscall_text=fs::read_to_string(&syscall).unwrap();
 let extract=|needle:&str|{let start=syscall_text.find(needle).unwrap();let open=start+syscall_text[start..].find('{').unwrap();let mut depth=1;let mut end=open+1;while depth>0{depth+=(syscall_text.as_bytes()[end]==b'{')as usize;depth-=(syscall_text.as_bytes()[end]==b'}')as usize;end+=1}syscall_text[start..end].to_owned()};
 fs::write(out.join("cold-syscall.rs"),[extract("fn pcie_cold_deny("),extract("pub(crate) fn close_handle(")].join("\n")).unwrap();
 println!("cargo:rerun-if-changed={}",syscall.display());
 let modules=format!(r#"
 pub mod board {{
  #[path={irqsave:?}]pub mod irqsave;
  #[path={aic_bindings:?}]pub mod aic_bindings;
  #[path={layout:?}]pub mod layout;
  pub mod pcie_inventory{{pub use super::layout;}}
  pub mod qcom_power{{pub struct Lease;}}
  pub mod qcom_wlfw{{pub struct Session;}}
  pub mod qcom_rmtfs{{pub struct Issuer;pub struct Backing;}}
  pub mod qcom_adsp_prepare{{pub struct InitializedSession;}}
  pub mod qcom_adsp_start{{pub struct RunningSession;}}
  #[path={link:?}]pub mod pcie_link_inventory;
  pub mod pcie_dma{{
   pub use crate::policy as core;
   #[path={capsule:?}]pub mod capsule;
   pub mod native{{pub fn register(_:&crate::board::pcie_link_inventory::Inventory){{crate::REGISTERED.fetch_add(1,::core::sync::atomic::Ordering::SeqCst);}}}}
   #[path={bootstrap:?}]pub mod bootstrap;
  }}
 }}
 "#,irqsave=a64.join("irqsave.rs"),aic_bindings=a64.join("aic_bindings.rs"),layout=a64.join("pcie_inventory/layout.rs"),link=a64.join("pcie_link_inventory.rs"),capsule=a64.join("pcie_dma/capsule.rs"),bootstrap=a64.join("pcie_dma/bootstrap.rs"));
 fs::write(out.join("modules.rs"),modules).unwrap();
}
