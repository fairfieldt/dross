use std::{fs, path::PathBuf};
fn function(text: &str, needle: &str) -> String {
    let start = text.find(needle).expect(needle);
    let a = start + text[start..].find('{').unwrap();
    let mut depth = 1;
    let mut end = a + 1;
    let bytes = text.as_bytes();
    while depth > 0 {
        depth += (bytes[end] == b'{') as usize;
        depth -= (bytes[end] == b'}') as usize;
        end += 1;
    }
    text[start..end].into()
}
fn main() {
    let kernel = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../..")
        .canonicalize()
        .unwrap();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let src = kernel.join("src");
    let a64 = src.join("platform/aarch64");
    let module = std::env::var_os("SIO_DENY_CONTROL_SOURCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| a64.join("sio_admac_deny"));
    println!("cargo:rerun-if-env-changed=SIO_DENY_CONTROL_SOURCE");
    let p = src.join("process.rs");
    let text = fs::read_to_string(&p).unwrap();
    let methods = [
        "pub fn is_dying(",
        "pub(crate) fn begin_dying(",
        "pub fn thread_exited(",
    ]
    .map(|n| function(&text, n))
    .join("\n");
    fs::write(
        out.join("process.rs"),
        format!(
            "use core::sync::atomic::Ordering;use crate::sched::Thread;impl Process{{{methods}}}"
        ),
    )
    .unwrap();
    let p2 = src.join("syscall.rs");
    fs::write(
        out.join("close.rs"),
        [
            function(
                &fs::read_to_string(&p2).unwrap(),
                "pub(crate) fn close_handle(",
            ),
            function(&fs::read_to_string(&p2).unwrap(), "fn sio_admac_deny("),
        ]
        .join("\n"),
    )
    .unwrap();
    let modules = format!(
        r#"
 pub mod pmgr{{#[path={pmgr:?}]mod inventory;pub(super) fn validate_inventory(t:&fdt::Fdt<'_>)->Result<(),&'static str>{{inventory::validate(t)}}}}
 pub mod sio{{
  #[path={core:?}]pub mod core;
  #[path={admission:?}]pub mod admission;
  #[path={control:?}]pub mod control;
  pub mod native{{pub fn register(){{crate::REGISTERED.fetch_add(1,::core::sync::atomic::Ordering::SeqCst);}}}}
  #[path={bootstrap:?}]pub mod bootstrap;
 }}
 pub mod native_test{{
  pub use crate::sio::{{core,control}};
  #[path={native:?}]mod actual;
  pub fn owns(s:u32)->bool{{actual::owns_irq(s)}}
  pub fn event(s:u32)->bool{{actual::handle_fault(s)}}
  pub fn registered_claim(p:&alloc::sync::Arc<crate::process::Process>,h:u32)->Result<u64,dross_abi::Error>{{actual::register();actual::controller().unwrap().request(p,h,0,0)}}
  pub fn views(p:u64,g:u64,d:u64)->impl crate::sio::core::Io{{unsafe{{actual::Native::from_admitted_views(p,g,d)}}}}
 }}
 "#,
        native = module.join("native.rs"),
        pmgr = a64.join("pmgr_inventory.rs"),
        core = module.join("core.rs"),
        admission = module.join("admission.rs"),
        control = module.join("control.rs"),
        bootstrap = a64.join("sio_admac_deny/bootstrap.rs")
    );
    fs::write(out.join("modules.rs"), modules).unwrap();
    for p in [p, p2] {
        println!("cargo:rerun-if-changed={}", p.display())
    }
}
