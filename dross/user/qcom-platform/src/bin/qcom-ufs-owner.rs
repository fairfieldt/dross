//! Finite OnePlus 6 UFS owner: hold real power votes before delegating MMIO.
//! The kernel keeps the APSS RSC and SMMU scopes restricted to this owner.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
use qcom_platform::{
    cmd_db::Database,
    native::{CommandDbMapping, NativeRegisters},
    rpmh::{Layout, Rsc},
    ufs::UfsPower,
};
dross_rt::main!(main);

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("OnePlus UFS owner bootstrap");
    // Validate child inputs before mutation. Neither a cold register grant nor
    // a bootstrap boolean is forwarded as proof of successful power ownership.
    let (Some(registers), Some(image)) = (
        boot.handle("resource/qcom-ufs-regs"),
        boot.handle("module/ufsd-sdm845-check"),
    ) else {
        println!("qcom-ufs-owner: missing cold controller or diagnostic module");
        return 1;
    };
    let dma = boot.handle("resource/qcom-ufs-dma");
    let group = boot.value("qcom-ufs-dma-group");
    let granule = boot.value("qcom-ufs-dma-granule");
    if dma.is_some() && (group.is_none() || granule != Some("4096")) {
        println!("qcom-ufs-owner: incomplete scoped DMA configuration");
        return 1;
    }
    let snapshot = CommandDbMapping::map(&boot).expect("validated firmware command DB snapshot");
    let db = Database::parse(snapshot.bytes()).expect("firmware command DB format");
    let mut power = UfsPower::prepare(&db).expect("OnePlus UFS power dependencies");
    let mut io = NativeRegisters::map(&boot).expect("Qualcomm cold control mappings");
    let mut rsc = Rsc::claim(
        &io,
        Layout {
            driver: 2,
            tcs_offset: 0xd00,
            active_first: 0,
            active_count: 2,
            total_count: 8,
        },
    )
    .expect("exclusive idle APSS RSC");
    println!(
        "qcom-ufs-owner: RSC {:08x}, power plan validated",
        rsc.inventory.version
    );
    if let Err(error) = power.hold(&mut io, &mut rsc) {
        println!("qcom-ufs-owner: power ownership uncertain {error:?}");
        println!("qcom-ufs-owner: votes retained; UFS grant not delegated");
        return 1;
    }
    assert!(power.owned());
    println!(
        "qcom-ufs-owner: {} RPMh acknowledgements; GCC/GDSC held",
        rsc.completed()
    );
    let mut child = Builder::default().handle("resource/ufs-mmio", registers);
    if let Some(authority) = dma {
        child = child
            .handle("resource/ufs-dma", authority)
            .value("ufs-dma-group", group.expect("checked DMA group"))
            .value("ufs-dma-granule", "4096");
    }
    let process = match bootstrap::spawn(image, "ufsd-sdm845-check", child, u64::MAX) {
        Ok(process) => process,
        Err(error) => {
            println!("qcom-ufs-owner: child failed to start {error:?}");
            return 1;
        }
    };
    let outcome = sys::process_wait(process, sys::after_ms(60_000));
    println!("qcom-ufs-owner: diagnostic result {outcome:?}; votes held until system reset");
    let _ = sys::close(process);
    if outcome == Ok(0) { 0 } else { 1 }
}
