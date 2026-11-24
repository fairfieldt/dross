//! Cold Qualcomm control resources for the trusted platform owner. Delegation
//! never asserts that peripheral power or DMA is ready. The only firmware read
//! is a bounded command DB copy after validating its live SRAM pointer.
//! Stock tree evidence: results/oneplus-6/port-20261111/.
use alloc::{format, string::String, sync::Arc, vec::Vec};
use crate::{memory::Memory,
    object::{Entry, Object}, resource::{Kind, Resource}};
use dross_abi::rights;

fn command_db(fdt: &fdt::Fdt<'_>) -> Option<(Arc<Memory>, u64)> {
    // Physical inventory 2026-11-11: pointer85fe0000/length0dc0. Bound all
    // reads by both the installed firmware pointer and the reserved extent.
    let reservation = fdt.find_node("/reserved-memory")?.children().any(|n|
        n.property("no-map").is_some() && extent(&n,0,0x85fe0000,0x20000));
    if !reservation { return None; }
    let pointer = crate::mem::map_mmio(0x0c3f0000,4096);
    let base = dross_abi::io::read32(pointer+12) as u64;
    let size = dross_abi::io::read32(pointer+16) as u64;
    if base != 0x85fe0000 || !(144..=0x20000).contains(&size) || size % 4 != 0 {
        return None;
    }
    let bytes = size.next_multiple_of(4096);
    // SAFETY: the exact full page-rounded extent lies in the verified no-map
    // reservation above; neither allocator nor normal direct map includes it.
    let source = unsafe {crate::paging::map_no_map_firmware(base,bytes).ok()?};
    let memory = Arc::new(Memory::anonymous(bytes,false,false).ok()?);
    for offset in (0..size).step_by(4) {
        memory.write(offset,&dross_abi::io::read32(source+offset).to_le_bytes()).ok()?;
    }
    Some((memory,size))
}

/// What ABL handed over for the display, from the tree only (no display register is read): the panel its DisplayDxe
/// chose, as ABL's command-line words name it, and the framebuffer the board tree describes.
fn display_handoff(fdt: &fdt::Fdt<'_>) {
    let args = fdt.find_node("/chosen").and_then(|c| c.property("bootargs")).map(|p| p.value).unwrap_or(&[]);
    for word in args.split(|&b| b == b' ' || b == 0).filter(|w| w.starts_with(b"msm_drm.") || w.windows(5).any(|w| w == b"panel")) {
        crate::println!("qcom-display: abl {}", core::str::from_utf8(&word[..word.len().min(160)]).unwrap_or("?"));
    }
    match super::board::framebuffer(fdt) {
        Some(fb) => crate::println!("qcom-display: framebuffer {}x{} stride {} px at {:#x}, {} bytes", fb.width, fb.height, fb.stride, fb.base, fb.size),
        None => crate::println!("qcom-display: no framebuffer in the tree"),
    }
}

fn compatible(n: &fdt::node::FdtNode<'_, '_>, names: &[&str]) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| names.contains(&s)))
}

fn extent(n: &fdt::node::FdtNode<'_, '_>, index: usize, base: u64, len: usize) -> bool {
    n.reg().and_then(|mut r| r.nth(index)).is_some_and(|r|
        r.starting_address as u64 == base && r.size == Some(len))
}

fn physical(description:&mut String, grants:&mut Vec<Entry>, name:&str, base:u64, size:u64) {
    super::devices::delegate_mmio_window(base,size);
    description.push_str(&format!("@resource/{name}\n{name}-base {base}\n{name}-size {size}\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {kind:Kind::Physical,base,size}))));
}

fn readonly(description:&mut String,grants:&mut Vec<Entry>,name:&str,base:u64,size:u64) {
    super::devices::delegate_mmio_window(base,size);
    description.push_str(&format!("@hardware/{name}\n{name}-base {base}\n{name}-size {size}\n"));
    grants.push(Entry::with_rights(Object::Memory(Arc::new(Memory::device(base,size))),
        rights::READ|rights::MAP|rights::TRANSFER|rights::DUPLICATE));
}
fn power_authority(description:&mut String,grants:&mut Vec<Entry>,name:&str,profile:u64) {
    description.push_str(&format!("@resource/{name}\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::PlatformPower,base:profile,size:1}))));
}

/// The Wi-Fi owner's grants (user/qcom-wland): WLAN's `SecureFirmware` resource (its rails and MSA assignment on the
/// modem's session, qcom_wlan), the WLAN block as Linux's ath10k_snoc maps it (8 MiB), its twelve copy-engine
/// interrupts (SPI 414-425, level) and, beside the Apps/UFS group, the stream-0x40 SMMU group. The block is mapped and
/// the domain made only once WLAN's rails are on (qcom_wlan::wlan_ready); before that, both refuse with ShouldWait.
fn wlan(description:&mut String, grants:&mut Vec<Entry>, ufs_dma_admitted:bool) {
    use wcn3990::snoc::regs::{MEMBASE,MEMBASE_BYTES};
    const CE_IRQ:u64=414+32;
    if !ufs_dma_admitted {
        crate::println!("qcom-wlan: no Apps/UFS SMMU group; no Wi-Fi grants");
        return;
    }
    let group=match crate::iommu::register_wlan() {
        Ok(group)=>group,
        Err(error)=>{crate::println!("qcom-wlan: no SMMU group {error:?}");return;}
    };
    description.push_str("@resource/qcom-wlan-firmware\n");
    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::SecureFirmware,base:dross_abi::secure_firmware::WLAN,size:1}))));
    super::devices::delegate_mmio_window(MEMBASE,MEMBASE_BYTES);
    description.push_str(&format!("@resource/qcom-wlan-regs\nqcom-wlan-regs-base {MEMBASE}\nqcom-wlan-regs-size {MEMBASE_BYTES}\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::Physical,base:MEMBASE,size:MEMBASE_BYTES}))));
    for intid in CE_IRQ..CE_IRQ+12 {
        crate::irq::configure(intid as u32,false);
    }
    description.push_str(&format!("@resource/qcom-wlan-irq\nqcom-wlan-irq {CE_IRQ}\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::Irq,base:CE_IRQ,size:12}))));
    description.push_str(&format!("@resource/qcom-wlan-dma\nqcom-wlan-dma-group {group}\nqcom-wlan-dma-granule 4096\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::SocDma,base:group,size:1}))));
}

fn adreno(fdt:&fdt::Fdt<'_>, description:&mut String, grants:&mut Vec<Entry>) -> bool {
    let gpu=fdt.all_nodes().find(|n|compatible(n,&["qcom,kgsl-3d0"])
        && extent(n,0,0x5000000,0x40000)
        && n.property("qcom,chipid").and_then(|p|p.as_usize())==Some(0x06030001));
    let gmu=fdt.all_nodes().find(|n|compatible(n,&["qcom,gpu-gmu"])
        && extent(n,0,0x506a000,0x30000) && extent(n,1,0xb200000,0x300000));
    let clocks=fdt.all_nodes().find(|n|compatible(n,&["qcom,gpucc-sdm845-v2"])
        && extent(n,0,0x5090000,0x9000));
    let smmu=fdt.all_nodes().find(|n|compatible(n,&["qcom,smmu-v2"])
        && extent(n,0,0x5040000,0x10000)
        && n.property("#global-interrupts").and_then(|p|p.as_usize())==Some(2)
        && n.property("interrupts").is_some_and(|p| {
            p.value.len()==120 && p.value.chunks_exact(12).enumerate().all(|(i,b)| {
                let spi=match i {0=>229,1=>231,_=>364+i as u32-2};
                b[0..4]==0u32.to_be_bytes() && b[4..8]==spi.to_be_bytes() && b[8..12]==4u32.to_be_bytes()
            })
        }));
    if gpu.is_none()||gmu.is_none()||clocks.is_none()||smmu.is_none(){return false;}
    description.push_str("qcom-adreno-chip-id 0x06030001\n");
    if super::qcom_pas::admit(fdt){
        description.push_str("@resource/qcom-adreno-zap-auth\n");
        grants.push(Entry::new(Object::Resource(Arc::new(Resource{
            kind:Kind::GpuZapAuth,base:super::qcom_pas::AUTHORITY,size:1,
        }))));
    }
    for offset in [0x44000,0x71000] {
        readonly(description,grants,&format!("qcom-gcc-{offset:x}"),0x100000+offset,4096);
    }
    readonly(description,grants,"qcom-gpucc",0x5090000,0x9000);
    for (name,base,size) in [
        // The writable data-path window ends before kernel-owned GPUCC.
        ("qcom-adreno-gmu-regs",0x506a000,0x26000),
        ("qcom-adreno-gpu-regs",0x5000000,0x40000),
        ("qcom-adreno-pdc",0xb280000,0x10000),
        ("qcom-adreno-pdc-seq",0xb480000,0x10000),
    ] {physical(description,grants,name,base,size);}
    super::devices::delegate_mmio_window(0x100000,4096);
    description.push_str("@hardware/qcom-gcc-pll0\n");
    grants.push(Entry::with_rights(Object::Memory(Arc::new(Memory::device(0x100000,4096))),
        rights::READ|rights::MAP|rights::DUPLICATE|rights::TRANSFER));
    for (name,stream,irq) in [("gmu",5,397),("gpu",0,396)] {
        if let Ok(group)=crate::iommu::register_adreno(stream,irq) {
            description.push_str(&format!("@resource/qcom-adreno-{name}-dma\nqcom-adreno-{name}-dma-group {group}\nqcom-adreno-{name}-dma-granule 4096\n"));
            grants.push(Entry::new(Object::Resource(Arc::new(Resource {kind:Kind::SocDma,base:group,size:1}))));
        }
    }
    true
}

pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let Some(root) = fdt.find_node("/") else { return };
    if !compatible(&root, &["qcom,sdm845"]) { return; }
    display_handoff(fdt);
    let gcc = fdt.all_nodes().find(|n| compatible(n, &["qcom,gcc-sdm845-v2.1", "qcom,gcc-sdm845", "qcom,sdm845-gcc"]));
    let rsc = fdt.all_nodes().find(|n| compatible(n, &["qcom,tcs-drv"])
        && n.property("qcom,drv-id").and_then(|p|p.as_usize()) == Some(2));
    let pointer = fdt.all_nodes().find(|n| compatible(n, &["qcom,cmd-db"])
        && extent(n, 0, 0x0c3f000c, 8));
    let ufs = fdt.all_nodes().find(|n| extent(n,0,0x01d84000,0x2500)
        && compatible(n,&["qcom,ufshc", "qcom,sdm845-ufshc"]));
    let (Some(gcc), Some(rsc), Some(_pointer)) = (gcc,rsc,pointer) else {
        crate::println!("qcom: stock platform control inventory unavailable"); return;
    };
    if !extent(&gcc,0,0x00100000,0x1f0000)
        || !extent(&rsc,0,0x179e0000,0x100)
        || !extent(&rsc,1,0x179e0d00,0x3000)
    { crate::println!("qcom: unsupported platform control extents"); return; }
    super::qcom_watchdog::inventory(fdt);
    super::qcom_recovery::inventory_if_requested(fdt);
    super::qcom_recovery_qualification::run_if_requested(fdt);
    let mut description = String::from("qcom-platform-version 1\nqcom-chip sdm845\nqcom-rsc-driver 2\nqcom-rsc-tcs-offset 3328\nqcom-cmd-db-pointer-offset 12\n");
    let mut grants = Vec::new();
    for offset in [0x52000,0x77000,0x82000,0x8c000] {
        readonly(&mut description,&mut grants,&format!("qcom-gcc-{offset:x}"),0x100000+offset,4096);
    }
    readonly(&mut description,&mut grants,"qcom-rsc",0x179e0000,0x4000);
    if ufs.is_some() {
        // The owner may forward this only after acquiring the required votes.
        // Its cold name is intentionally distinct from ufsd's powered contract.
        physical(&mut description,&mut grants,"qcom-ufs-regs",0x01d84000,0x3000);
    }
    let mut ufs_dma_admitted=false;
    if ufs.is_some() {
        let matches = fdt.all_nodes().any(|n| compatible(&n,&["qcom,qsmmu-v500"])
            && extent(&n,0,0x15000000,0x80000)
            && n.property("qcom,enable-static-cb").is_none()
            && n.property("qcom,static-ns-cbs").is_none()
            && n.property("#global-interrupts").and_then(|p|p.as_usize()) == Some(1)
            && n.property("interrupts").is_some_and(|p| {
                if p.value.len() != 65*12 { return false; }
                p.value.chunks_exact(12).enumerate().all(|(i,entry)| {
                    let expected = match i {
                        0 => 65,
                        1..=23 => 96+(i as u32-1),
                        24..=35 => 181+(i as u32-24),
                        _ => 315+(i as u32-36),
                    };
                    entry[0..4] == 0u32.to_be_bytes()
                        && entry[4..8] == expected.to_be_bytes()
                        && entry[8..12] == 4u32.to_be_bytes()
                })
            }));
        if matches {
            if let Ok(group) = crate::iommu::register_ufs(crate::iommu::UfsScope {
                controller:0x01d84000,gcc:0x100000,smmu:0x15000000,
                smmu_size:0x80000,stream:0x100,mask:15,irq:128,
            }) {
                ufs_dma_admitted=true;
                description.push_str(&format!("@resource/qcom-ufs-dma\nqcom-ufs-dma-group {group}\nqcom-ufs-dma-granule 4096\n"));
                grants.push(Entry::new(Object::Resource(Arc::new(Resource {
                    kind:Kind::SocDma,base:group,size:1,
                }))));
            }
        }
    }
    let gpu_admitted=adreno(fdt,&mut description,&mut grants);
    super::devices::delegate_mmio_window(0x0c3f0000,4096);
    description.push_str("@hardware/qcom-cmd-db-pointer\n");
    grants.push(Entry::with_rights(Object::Memory(Arc::new(Memory::device(0x0c3f0000,4096))),
        rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE));
    let command_db_result=command_db(fdt);
    crate::println!("qcom-rmtfs: cold db={} ufs={} dma={}",command_db_result.is_some(),ufs.is_some(),ufs_dma_admitted);
    if let Some((snapshot,size)) = command_db_result {
        let power_registration=super::qcom_power::register(snapshot.clone(),size,ufs.is_some(),gpu_admitted);
        crate::println!("qcom-rmtfs: gates db=1 ufs={} dma={} power={power_registration:?}",ufs.is_some(),ufs_dma_admitted);
        if power_registration.is_ok() {
            if ufs.is_some(){power_authority(&mut description,&mut grants,"qcom-ufs-power",super::qcom_power::UFS);}
            if gpu_admitted{power_authority(&mut description,&mut grants,"qcom-gpu-power",super::qcom_power::GPU);}
            // The touchscreen's mechanism for userland's qcom-touchd (qcom_touch_power.rs): its power profile, I2C12's
            // registers (mapped only under that lease), its interrupt and the sensor's five pins, read and write.
            match super::qcom_power::register_optional_touch(fdt) {
                Ok(())=>{
                    use super::qcom_touch_power::{ATTENTION,ATTENTION_SOURCE,PINS,SE};
                    power_authority(&mut description,&mut grants,"qcom-touch-power",super::qcom_power::TOUCH);
                    physical(&mut description,&mut grants,"qcom-touch-se",SE.0,SE.1);
                    // The attention line, a pin of the TLMM summary interrupt the kernel now holds as a cascade
                    // (qcom_tlmm_irq.rs); phone-buttonsd's bind of the summary keeps its slider pins.
                    let attention=PINS.iter().find(|(pin,_)|*pin==ATTENTION).map(|&(pin,page)|(pin,page));
                    match attention.map(|pin|super::qcom_tlmm_irq::register(&[pin])) {
                        Some(Ok(()))=>{
                            description.push_str(&format!("@resource/qcom-touch-irq\nqcom-touch-irq-source {ATTENTION_SOURCE}\n"));
                            grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::Irq,base:ATTENTION_SOURCE as u64,size:1}))));
                        },
                        other=>crate::println!("qcom-touch: no attention interrupt {:?}",other.map(|r|r.err())),
                    }
                    for (pin,page) in PINS {
                        super::devices::delegate_mmio_window(page,4096);
                        description.push_str(&format!("@hardware/qcom-tlmm-gpio{pin}\n"));
                        grants.push(Entry::with_rights(Object::Memory(Arc::new(Memory::device(page,4096))),
                            rights::READ|rights::WRITE|rights::MAP|rights::TRANSFER|rights::DUPLICATE));
                    }
                },
                Err(error)=>crate::println!("qcom-touch: metadata/policy refused {error:?}"),
            }
            match super::qcom_power::register_optional_mss(fdt) {
                Ok(()) => {
                    power_authority(&mut description,&mut grants,"qcom-mss-power",super::qcom_power::MSS);
                    description.push_str("@resource/qcom-mss-start\n");
                    grants.push(Entry::new(Object::Resource(Arc::new(Resource{
                        kind:Kind::MssStart,base:1,size:1,
                    }))));
                    // The modem service's: its SecureFirmware session (TrustZone assignments, clocks, reset) and the
                    // SoC-global IPC pieces (doorbell, SMEM allocation); qcom_secure_firmware. The modem starts once a
                    // boot. (`qcom-mss-start` is only MEM_SEAL_FIRMWARE's authority, for the modem's files.)
                    description.push_str("@resource/qcom-mss-firmware\n@resource/qcom-ipc-modem\n");
                    grants.push(Entry::new(Object::Resource(Arc::new(Resource{
                        kind:Kind::SecureFirmware,base:dross_abi::secure_firmware::MSS,size:1,
                    }))));
                    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::QcomIpc,base:1,size:1}))));
                    match super::qcom_wlan::register(fdt){
                        Ok(())=>wlan(&mut description,&mut grants,ufs_dma_admitted),
                        Err(error)=>crate::println!("qcom-wlan: qcom,icnss metadata refused {error:?}"),
                    }
                },
                Err(error) => crate::println!("qcom-mss-power: metadata refused {error:?}"),
            }
            match super::qcom_power::register_optional_adsp(fdt) {
                Ok(())=>{
                    power_authority(&mut description,&mut grants,"qcom-adsp-power",super::qcom_power::ADSP);
                    match super::qcom_adsp_prepare::register(fdt){
                        Ok(())=>{
                            description.push_str("@resource/qcom-adsp-prepare\n");
                            grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::AdspPrepare,base:1,size:1}))));
                            match super::qcom_adsp_start::register(fdt){
                                Ok(())=>{
                                    description.push_str("@resource/qcom-adsp-start\n");
                                    grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::AdspStart,base:1,size:1}))));
                                    // The speaker amplifier and QUAT MI2S pads, used only
                                    // through a running ADSP's speaker tone.
                                    if let Err(error)=super::qcom_speaker_amp::register(fdt){crate::println!("speaker-amp: metadata refused {error:?}");}
                                },
                                Err(error)=>crate::println!("qcom-adsp-start: metadata refused {error:?}"),
                            }

                        },
                        Err(error)=>crate::println!("qcom-adsp-prepare: metadata refused {error:?}"),
                    }
                },
                Err(error)=>crate::println!("qcom-adsp-power: optional metadata/policy refused {error:?}"),
            }
            // USB device mode: the power profile, the driver's three windows (mapped
            // only under the lease), the handed tree's PHY sequence and, beside the
            // Apps/UFS group, the controller's private SMMU bank.
            match super::qcom_power::register_optional_usb(fdt) {
                Ok(tuning)=>{
                    use super::qcom_usb_power::{CORE,PHY,QSCRATCH};
                    power_authority(&mut description,&mut grants,"qcom-usb-power",super::qcom_power::USB);
                    for (name,(base,size)) in [("qcom-usb-core",CORE),("qcom-usb-qscratch",QSCRATCH),("qcom-usb-phy",PHY)] {
                        physical(&mut description,&mut grants,name,base,size);
                    }
                    if let Some(sequence)=super::qcom_usb_power::phy_sequence() {
                        description.push_str(&format!("qcom-usb-phy-seq {sequence}\n"));
                    }
                    // The phone's own serial number, as its bootloader puts it on the command line: what tells two
                    // phones on one host apart. Nothing else is taken from the word.
                    let args=fdt.find_node("/chosen").and_then(|c|c.property("bootargs")).and_then(|p|p.as_str()).unwrap_or("");
                    if let Some(serial)=args.split(' ').find_map(|word|word.strip_prefix("androidboot.serialno="))
                        .filter(|s|(1..=32).contains(&s.len())&&s.bytes().all(|b|b.is_ascii_alphanumeric())) {
                        description.push_str(&format!("qcom-serial {serial}\n"));
                    }
                    // The A/B slot the bootloader started (androidboot.slot_suffix=_a or _b): phone-modemd checks it
                    // against the GPT before marking that slot's boot successful.
                    if let Some(slot)=args.split(' ').find_map(|word|word.strip_prefix("androidboot.slot_suffix="))
                        .and_then(|s|match s {"_a"=>Some('a'),"_b"=>Some('b'),_=>None}) {
                        description.push_str(&format!("qcom-slot {slot}\n"));
                    }
                    let dma=if ufs_dma_admitted {crate::iommu::register_usb()} else {Err(dross_abi::Error::NotSupported)};
                    match dma {
                        Ok(group)=>{
                            description.push_str(&format!("@resource/qcom-usb-dma\nqcom-usb-dma-group {group}\nqcom-usb-dma-granule 4096\n"));
                            grants.push(Entry::new(Object::Resource(Arc::new(Resource{kind:Kind::SocDma,base:group,size:1}))));
                        },
                        Err(error)=>crate::println!("qcom-usb: no SMMU group {error:?}"),
                    }
                    crate::println!("qcom-usb: admitted, PHY tuning {tuning:?}");
                },
                Err(error)=>crate::println!("qcom-usb: metadata/policy refused {error:?}"),
            }
            match super::qcom_power::register_optional_bt(fdt) {
                Ok(())=>{
                    power_authority(&mut description,&mut grants,"qcom-bt-power",super::qcom_power::BT);
                    super::qcom_bt_user_uart::publish(fdt,&mut description,&mut grants);
                },
                Err(error)=>crate::println!("qcom-bt-uart: optional metadata/policy refused {error:?}"),
            }
            // The 6T's TI pack gauge for userland's qcom-gauged (qcom_gauge_power.rs): its power profile, I2C10's
            // registers (mapped only under that lease) and the two bus pins, read and write. The OnePlus 6's tree
            // has no admitted gauge wiring, so it gets none of these.
            match super::qcom_power::register_optional_gauge(fdt) {
                Ok(())=>{
                    use super::qcom_gauge_power::{PINS,SE};
                    power_authority(&mut description,&mut grants,"qcom-gauge-power",super::qcom_power::GAUGE);
                    physical(&mut description,&mut grants,"qcom-gauge-se",SE.0,SE.1);
                    for (pin,page) in PINS {
                        super::devices::delegate_mmio_window(page,4096);
                        description.push_str(&format!("@hardware/qcom-tlmm-gpio{pin}\n"));
                        grants.push(Entry::with_rights(Object::Memory(Arc::new(Memory::device(page,4096))),
                            rights::READ|rights::WRITE|rights::MAP|rights::TRANSFER|rights::DUPLICATE));
                    }
                },
                Err(error)=>crate::println!("qcom-gauge: metadata/policy refused {error:?}"),
            }
        }
        if fdt.find_node("/soc/qcom,lpass@17300000").is_some() {
            match super::qcom_adsp_inventory::register(fdt,snapshot.clone(),size) {
                Ok(()) => {
                    description.push_str("@resource/qcom-adsp-inventory\n");
                    grants.push(Entry::with_rights(Object::Resource(Arc::new(Resource {
                        kind:Kind::AdspInventory,base:1,size:1,
                    })),rights::READ | rights::TRANSFER | rights::DUPLICATE));
                },
                Err(error) => crate::println!("qcom-adsp-inventory: metadata refused {error:?}"),
            }
        }
        description.push_str(&format!("@hardware/qcom-cmd-db\nqcom-cmd-db-bytes {size}\n"));
        grants.push(Entry::with_rights(Object::Memory(snapshot),
            rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE));
    }
    // The trusted SMEM owner starts with read-only access. This does not grant
    // allocation, descriptor publication, hardware-lock or IPC-kick authority.
    if fdt.all_nodes().any(|n| compatible(&n,&["qcom,smem"])
        && extent(&n,0,0x86000000,0x200000))
        && fdt.find_node("/reserved-memory").is_some_and(|p|p.children().any(|n|
            n.property("no-map").is_some() && extent(&n,0,0x86000000,0x200000)))
    {
        description.push_str("@hardware/qcom-smem\nqcom-smem-base 2248146944\nqcom-smem-size 2097152\n");
        // SAFETY: exact extent is a live no-map reservation above. Board::read
        // removes it from the WB direct map; the frame allocator excludes it.
        if let Ok(memory)=unsafe {Memory::firmware_noncached(0x86000000,0x200000)} {
            grants.push(Entry::with_rights(Object::Memory(Arc::new(memory)),
                rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE));
        } else {
            panic!("validated SMEM firmware view unavailable");
        }
    }
    // SPMI custody follows the typed boot request after stock inventory validation.
    if let Ok(reset) = super::qcom_pmic::register(fdt) {
        use qcom_spmi::grants::{self, Kind as G};
        let pinctrl = fdt.find_node("/soc/pinctrl@03400000").is_some_and(|n| compatible(&n,&["qcom,sdm845-pinctrl-v2"]));
        let bits = |r: u8| {
            (if r & grants::READ != 0 { rights::READ } else { 0 }) | (if r & grants::WRITE != 0 { rights::WRITE } else { 0 })
                | (if r & grants::TRANSFER != 0 { rights::TRANSFER } else { 0 }) | (if r & grants::DUPLICATE != 0 { rights::DUPLICATE } else { 0 })
                | (if r & grants::MAP != 0 { rights::MAP } else { 0 })
        };
        let delegated = reset.is_some();
        if let Some(entry) = reset {
            description.push_str("@resource/qcom-spmi-reset\n");
            grants.push(entry);
            crate::irq::configure(grants::SPMI_INTID as u32, false);
            let journal = Memory::anonymous(4096, false, false).expect("SPMI owner journal");
            description.push_str("@resource/qcom-spmi-journal\n");
            grants.push(Entry::with_rights(Object::Memory(Arc::new(journal)),
                rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE));
            if fdt.find_node("/chosen").is_some_and(|n| n.property("dross,native-probe-watchdog").is_some()) {
                description.push_str("@resource/qcom-key-wait\n");
                grants.push(Entry::with_rights(Object::Resource(Arc::new(Resource {
                    kind: Kind::QcomKeyWait, base: 0, size: 1,
                })), rights::WRITE | rights::TRANSFER | rights::DUPLICATE));
            }
        }
        for row in grants::GRANTS.iter().chain(grants::OWNER.iter().filter(|_| delegated)) {
            let resource = |kind, base, size| Object::Resource(Arc::new(Resource { kind, base, size }));
            let object = match row.kind {
                G::Mmio { base, len } => {
                    super::devices::delegate_mmio_window(base, len);
                    Object::Memory(Arc::new(Memory::device(base, len)))
                }
                G::Irq { intid } => resource(Kind::Irq, intid, 1),
                G::PinPage { page, .. } => {
                    if !pinctrl { continue; }
                    super::devices::delegate_mmio_window(page, 4096);
                    Object::Memory(Arc::new(Memory::device(page, 4096)))
                }
            };
            description.push_str(&format!("@{}\n", row.name));
            grants.push(Entry::with_rights(object, bits(row.rights)));
        }
    }
    if let Err(error) = super::qcom_watchdog_runtime::arm_if_requested(fdt) {
        crate::println!("qcom-probe-guard: refusing finite boot: {}", error);
        crate::log_ring::finish();
        super::power::psci_reset();
    }
    #[cfg(feature = "enchilada-reset-snapshot")]
    enchilada_reset_snapshot(fdt);
    #[cfg(feature="enchilada-hold-reset")]
    hold_codec_reset(fdt);
    // As many messages as the grants need (devices::collection); init reads every one the description names.
    crate::println!("qcom: platform collection holds {} grants",grants.len());
    text.push_str("@hardware/qcom-platform\n");
    handles.push(super::devices::collection(description,grants,"Qualcomm"));
}

/// Finite read-only qualification image only. Booted only after the operator's
/// scoped permission; a tree marker is NOT user consent. GPIO64 is reset, not
/// a microphone pin. No pad writes, codec bus access, IRQ setup or grants.
#[cfg(feature = "enchilada-reset-snapshot")]
fn enchilada_reset_snapshot(tree: &fdt::Fdt<'_>) {
    use core::sync::atomic::{AtomicBool, Ordering};
    static TAKEN: AtomicBool = AtomicBool::new(false);
    let chosen = tree.find_node("/chosen");
    if !super::qcom_watchdog_runtime::snapshot_guard_ready() || !chosen.is_some_and(|c| {
        c.property("dross,enchilada-reset-snapshot").is_some_and(|p| p.value == b"A6003-GPIO64-v1\0")
            && c.property("dross,native-probe-watchdog").is_some_and(|p| p.value.is_empty())
            && c.property("dross,deadline-guard").is_none()
            && c.property("dross,usb-session-ms").is_none()
    }) || !tree.find_node("/soc/pinctrl@03400000").is_some_and(|n|
        compatible(&n, &["qcom,sdm845-pinctrl-v2"]) && extent(&n, 0, 0x03400000, 0xc00000))
        || TAKEN.swap(true, Ordering::AcqRel) {
        crate::println!("phone-reset-snapshot: refused; no pin read");
        return;
    }
    // North tile + GPIO64 stride; pins and masks from the codec plan §5.
    let page = crate::mem::map_mmio(0x03940000, 4096);
    let ctl = dross_abi::io::read32(page);
    let io = dross_abi::io::read32(page + 4);
    let low = qcom_audio::enchilada_off::reset_observed_low(ctl, io);
    crate::println!("phone-reset-snapshot: ctl={ctl:08x} io={io:08x} reset_low={low}");
}

/// Fixed finite image only. Assert reset, never release or pulse it. Nothing
/// else owns this pin in this image; both the latch and pad must read low.
#[cfg(feature="enchilada-hold-reset")]
fn hold_codec_reset(tree:&fdt::Fdt<'_>){
    use dross_abi::io::{read32,write32};
    if !super::qcom_watchdog_runtime::snapshot_guard_ready() || !tree.find_node("/chosen").is_some_and(|c|
        c.property("dross,enchilada-hold-reset").is_some_and(|v|v.value==b"A6003-GPIO64-HOLD1\0") && c.property("dross,native-probe-watchdog").is_some_and(|v|v.value.is_empty()) && c.property("dross,deadline-guard").is_none() && c.property("dross,usb-session-ms").is_none()) || !tree.find_node("/soc/pinctrl@03400000").is_some_and(|n|compatible(&n,&["qcom,sdm845-pinctrl-v2"])&&extent(&n,0,0x03400000,0xc00000)){return}
    let page=crate::mem::map_mmio(0x03940000,4096);let ctl=read32(page);let before=read32(page+4);
    // Only adopt the exactly observed input/pulldown with its pad low. Never
    // clear mux bits to steal a peripheral, or drive against a high pad.
    if ctl!=1||before!=0{crate::println!("phone-codec-cutoff: refused initial ctl={ctl:x} io={before:x}");return}
    write32(page+4,0);crate::dma_noncached::barrier();if read32(page+4)!=0||read32(page)!=ctl{return}
    write32(page,ctl|(1<<9));crate::dma_noncached::barrier();let c=read32(page);let v=read32(page+4);
    let low=qcom_audio::enchilada_off::reset_observed_low(c,v);crate::println!("phone-codec-cutoff: ctl={c:08x} io={v:08x} reset_held={low}; held until reboot");
}
