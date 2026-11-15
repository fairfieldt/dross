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
    println!("cargo:rerun-if-env-changed=SIO_DENY_BOOTSTRAP_SOURCE");
    println!("cargo:rerun-if-env-changed=SIO_DENY_GROUP_SOURCE");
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
    let devices = fs::read_to_string(a64.join("devices.rs")).unwrap();
    fs::write(out.join("mtp.rs"), [function(&devices,"fn mtp_resources("), function(&devices,"fn usb_resources("), function(&devices,"pub fn interrupt_of("), function(&devices,"pub fn interrupt_named("), function(&devices,"pub fn interrupt_at(")].join("\n")).unwrap();
    for name in ["native.rs", "aic_sio.rs"] {
        let source = if name == "native.rs" { module.join(name) } else { a64.join(name) };
        println!("cargo:rerun-if-changed={}",source.display());
        fs::write(out.join(name), fs::read_to_string(source).unwrap().replace("use dross_abi::io;", "use crate::native_bus::io;")).unwrap();
    }
    println!("cargo:rerun-if-changed={}",a64.join("devices.rs").display());
    let modules = format!(
        r#"
 #[path={groups:?}]pub mod dart_groups;
 // The kernel's board module as object.rs and dart_groups see it: the PCIe layout (geometry) and opaque session types.
 pub mod board{{
  pub mod pcie_inventory{{#[path={layout:?}]pub mod layout;}}
  pub mod qcom_power{{pub struct Lease;}}
  pub mod qcom_wlfw{{pub struct Session;}}
  pub mod qcom_rmtfs{{pub struct Issuer;pub struct Backing;}}
  pub mod qcom_adsp_prepare{{pub struct InitializedSession;}}
  pub mod qcom_adsp_start{{pub struct RunningSession;}}
 }}
 #[path={aic_source:?}]pub(crate) mod aic_source;
 pub mod pmgr{{#[path={pmgr:?}]mod inventory;pub(super) fn validate_inventory(t:&fdt::Fdt<'_>)->Result<(),&'static str>{{inventory::validate(t)}}}}
 pub mod sio{{
  #[path={core:?}]pub mod core;
  #[path={admission:?}]pub mod admission;
  #[path={control:?}]pub mod control;
  pub mod native{{pub fn register()->bool{{crate::REGISTERED.fetch_add(1,::core::sync::atomic::Ordering::SeqCst);true}}}}
  #[path={bootstrap:?}]pub mod bootstrap;
  pub fn admitted(t:&fdt::Fdt<'_>)->bool{{bootstrap::admitted(t)}}
 }}
 pub mod native_test{{
  #[path={fresh_guard:?}]pub mod empty_guard;
  #[path={fresh:?}]pub mod fresh;
  pub use crate::sio::{{core,control}};
  #[path={native:?}]mod actual;
  pub fn owns(s:u32)->bool{{actual::owns_irq(s)}}
  pub fn event(s:u32)->bool{{actual::handle_fault(s)}}
  pub fn registered_claim(p:&alloc::sync::Arc<crate::process::Process>,h:u32)->Result<u64,dross_abi::Error>{{actual::register();actual::controller().unwrap().request(p,h,0,0)}}
  pub fn views(p:u64,g:u64,d:u64)->impl crate::sio::core::Io{{
   let aic=Box::leak(vec![0u32;0x8000/4].into_boxed_slice());
   coupled(p,g,d,crate::aic_source::SioFaultSource::new(aic.as_ptr() as u64,0x8000,1024,896).unwrap(),Box::leak(Box::new(crate::sio::core::FaultLatch::new())))
  }}
  pub(crate) fn coupled(p:u64,g:u64,d:u64,a:crate::aic_source::SioFaultSource,l:&'static crate::sio::core::FaultLatch)->impl crate::sio::core::Io+fresh::ReadIo{{unsafe{{actual::Native::from_admitted_views(p,g,d,a,l)}}}}
 }}
 "#,
        layout = a64.join("pcie_inventory/layout.rs"),
        fresh_guard = a64.join("sio_admac_deny/empty_guard.rs"),
        fresh = a64.join("sio_admac_deny/fresh.rs"),
        groups = std::env::var_os("SIO_DENY_GROUP_SOURCE").map(PathBuf::from).unwrap_or_else(|| a64.join("dart_groups.rs")),
        aic_source = out.join("aic_sio.rs"),
        native = out.join("native.rs"),
        pmgr = a64.join("pmgr_inventory.rs"),
        core = module.join("core.rs"),
        admission = module.join("admission.rs"),
        control = module.join("control.rs"),
        bootstrap = std::env::var_os("SIO_DENY_BOOTSTRAP_SOURCE").map(PathBuf::from).unwrap_or_else(|| a64.join("sio_admac_deny/bootstrap.rs"))
    );
    fs::write(out.join("modules.rs"), modules).unwrap();
    for p in [p, p2] {
        println!("cargo:rerun-if-changed={}", p.display())
    }
}
