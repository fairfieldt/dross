// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 SE6 delegation. The user owner performs the pin and FIFO sequences.
//! GCC, the Apps SMMU, PDC and GPI remain outside its mappings.
use super::qcom_bt_uart::{EngineReads, PINS, SE, Se6Rcg, WRAPPER, cells, common_error, compatible, enabled, phandle};
use super::qcom_power::{LeaseArc, bt_operation};
use crate::{
    mem,
    memory::Memory,
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, bt_uart as abi, io, vm};
use qcom_geni::uart::{self, reg};
use qcom_platform::{
    Registers,
    bt::{UART_7M3728, UART_102M4},
    geni::{self, Engine},
};
use spin::Mutex;

const GRANT: &str = "@resource/qcom-bt-uart\n";
const PINS_BASE: u64 = PINS[0].1;
static ADMITTED: AtomicBool = AtomicBool::new(false);

enum Custody {
    Free,
    Legacy,
    Owner { process: Weak<Process>, clean: bool },
    Stopped { clean: bool },
}
static CUSTODY: Mutex<Custody> = Mutex::new(Custody::Free);

fn source_admitted(tree: &fdt::Fdt<'_>) -> Option<()> {
    let se = tree.find_node("/soc/qcom,qup_uart@0x898000")?;
    let pdc = tree.find_node("/soc/interrupt-controller@0xb220000")?;
    let gic = tree.find_node("/soc/interrupt-controller@17a00000")?;
    let pdc_id = phandle(tree, &pdc)?;
    let gic_id = phandle(tree, &gic)?;
    // Downstream pdc.c forwards this specifier unchanged. The SDM845 v2
    // PDC pin table has no entry for INTID 639, so only the GIC is involved.
    let irq = se.property("interrupts-extended")?.value;
    if !compatible(&pdc, "qcom,pdc-sdm845-v2")
        || !compatible(&gic, "arm,gic-v3")
        || !cells(&pdc, "reg", &[0x0b220000, 0x400])
        || !cells(&gic, "reg", &[0x17a00000, 0x10000, 0x17a60000, 0x100000])
        || !cells(&pdc, "interrupt-parent", &[gic_id])
        || irq.len() != 28
        || irq.get(..4)? != pdc_id.to_be_bytes()
        || tree.find_node("/soc/i2c@898000").is_some_and(|node| enabled(&node))
    {
        return None;
    }
    let apps = tree.find_node("/soc/apps-smmu@0x15000000")?;
    let apps_id = phandle(tree, &apps)?;
    let cb = tree.find_node("/soc/qcom,qupv3_0_geni_se@8c0000/qcom,iommu_qupv3_0_geni_se_cb")?;
    let gpi = tree.find_node("/soc/qcom,gpi-dma@0x800000")?;
    if !compatible(&apps, "qcom,qsmmu-v500")
        || !cells(&apps, "reg", &[0x15000000, 0x80000, 0x150c2000, 0x20])
        || !compatible(&cb, "qcom,qupv3-geni-se-cb")
        || !cells(&cb, "iommus", &[apps_id, crate::iommu::BT_SE_DMA_SID, 0])
        || !compatible(&gpi, "qcom,gpi-dma")
        || !cells(&gpi, "iommus", &[apps_id, crate::iommu::BT_GPI_DMA_SID, 0])
    {
        return None;
    }
    Some(())
}

/// Called after stock Bluetooth admission and before init can derive mappings.
pub(super) fn publish(tree: &fdt::Fdt<'_>, description: &mut alloc::string::String, grants: &mut Vec<Entry>) {
    if source_admitted(tree).is_none() {
        crate::println!("bt-uart: user grant refused: IRQ or DMA source metadata");
        return;
    }
    for op in [abi::MAP_ENGINE, abi::MAP_PINS, abi::MAP_WRAPPER] {
        let (base, len, _) = window(op).unwrap();
        super::devices::delegate_mmio_window(base, len);
    }
    crate::irq::configure(abi::IRQ, false);
    ADMITTED.store(true, Ordering::Release);
    description.push_str(GRANT);
    grants.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::BtUart, base: u64::from(abi::IRQ), size: 1 }))));
}

fn window(op: u64) -> Option<(u64, u64, u64)> {
    let rw = vm::READ | vm::WRITE;
    Some(match op {
        abi::MAP_ENGINE => (SE, abi::ENGINE_BYTES, rw),
        abi::MAP_PINS => (PINS_BASE, abi::PINS_BYTES, rw),
        abi::MAP_WRAPPER => (WRAPPER, abi::WRAPPER_BYTES, vm::READ),
        _ => return None,
    })
}

fn grant(resource: &Resource) -> Result<(), Error> {
    if resource.kind != Kind::BtUart {
        return Err(Error::WrongType);
    }
    if resource.base != u64::from(abi::IRQ) || resource.size != 1 || !ADMITTED.load(Ordering::Acquire) {
        return Err(Error::AccessDenied);
    }
    Ok(())
}

fn owns(custody: &Custody, caller: &Arc<Process>) -> bool {
    matches!(custody, Custody::Owner { process, clean: false } if process.as_ptr() == Arc::as_ptr(caller))
}

pub(crate) fn authorize_irq(caller: &Arc<Process>, resource: &Resource, source: u64) -> Result<bool, Error> {
    if resource.kind == Kind::BtUart {
        grant(resource)?;
        if source != u64::from(abi::IRQ) || !owns(&CUSTODY.lock(), caller) {
            return Err(Error::AccessDenied);
        }
        return Ok(true);
    }
    // An IRQ root cannot bypass the process-bound SE6 grant.
    if source == u64::from(abi::IRQ) && ADMITTED.load(Ordering::Acquire) {
        return Err(Error::AccessDenied);
    }
    Ok(false)
}

pub(super) fn claim_legacy() -> Result<(), Error> {
    let mut state = CUSTODY.lock();
    match *state {
        Custody::Free | Custody::Legacy => {
            *state = Custody::Legacy;
            Ok(())
        }
        _ => Err(Error::Busy),
    }
}

#[cfg(feature = "audit-test")]
pub(super) fn audit_unadmitted(caller: &Arc<Process>) {
    let exact = Resource { kind: Kind::BtUart, base: abi::IRQ.into(), size: 1 };
    assert!(matches!(exact.sub(exact.base, 1), Err(Error::AccessDenied)));
    assert_eq!(grant(&exact), Err(Error::AccessDenied));
    assert_eq!(authorize_irq(caller, &exact, abi::IRQ.into()), Err(Error::AccessDenied));
    let root = Resource::root(Kind::Irq, 1020);
    assert_eq!(authorize_irq(caller, &root, abi::IRQ.into()), Ok(false));
    crate::println!("bt-uart: exact grant and IRQ refused without SDM845 admission");
}

pub(super) fn process_gone(caller: &Process) {
    let mut state = CUSTODY.lock();
    if let Custody::Owner { process, clean } = &*state {
        if core::ptr::eq(process.as_ptr(), caller) {
            if !*clean {
                crate::println!("bt-uart: SE6 owner exited without quiescing; state retained");
            }
            *state = Custody::Stopped { clean: *clean };
        }
    }
}

fn clock_ready(gcc: &impl Registers) -> Result<(), Error> {
    let first = geni::observe_clock(gcc, Engine::Uart6).map_err(common_error)?;
    let second = geni::observe_clock(gcc, Engine::Uart6).map_err(common_error)?;
    geni::stable_controller(&first, &second).map_err(common_error)?;
    if first.dfs & 1 != 0 {
        return Err(Error::NotSupported);
    }
    Ok(())
}

fn idle_engine() -> Result<uart::Inventory, Error> {
    let engine = uart::inventory(&EngineReads(mem::map_mmio(SE, abi::ENGINE_BYTES))).map_err(|_| Error::Busy)?;
    if engine.main_active() || engine.secondary_active() || engine.dma_mode || engine.gsi_events != 0 {
        return Err(Error::Busy);
    }
    Ok(engine)
}

fn quiescent() -> Result<(), Error> {
    let engine = idle_engine()?;
    uart::check_handoff(&engine).map_err(|_| Error::Busy)?;
    let at = mem::map_mmio(SE, abi::ENGINE_BYTES);
    if engine.rx_status & 0x01ff_ffff != 0
        || [reg::IRQ_ENABLE, reg::S_IRQ_ENABLE, reg::SE_IRQ_ENABLE].iter().any(|&r| io::read32(at + u64::from(r)) != 0)
    {
        return Err(Error::Busy);
    }
    Ok(())
}

pub(crate) fn control(caller: &Arc<Process>, resource: &Resource, lease: &LeaseArc, op: u64) -> Result<u64, Error> {
    grant(resource)?;
    if op > abi::QUIESCED {
        return Err(Error::InvalidArgs);
    }
    if op == abi::BEGIN {
        // Authenticate before reading the SMMU. Its lock also covers UFS and
        // WLAN configuration, which can inspect platform power, so do not
        // hold the power registry lock across this read.
        bt_operation(caller, lease, |_| Ok(()))?;
        crate::iommu::verify_bt_dma_blocked()?;
    }
    let map = window(op);
    let result = bt_operation(caller, lease, |gcc| {
        let mut state = CUSTODY.lock();
        if op == abi::BEGIN {
            let restarted = match &*state {
                Custody::Free => false,
                Custody::Stopped { clean: true } => true,
                Custody::Stopped { clean: false } => {
                    crate::println!("bt-uart: SE6 retained after unclean owner exit; reboot required");
                    return Err(Error::Busy);
                }
                _ => return Err(Error::Busy),
            };
            clock_ready(gcc)?;
            if restarted {
                quiescent().inspect_err(|_| crate::println!("bt-uart: SE6 retained; stop readback changed"))?;
            }
            *state = Custody::Owner { process: Arc::downgrade(caller), clean: false };
            if restarted {
                crate::println!("bt-uart: quiesced SE6 reacquired");
            }
            return Ok(());
        }
        if !owns(&state, caller) {
            return Err(Error::AccessDenied);
        }
        clock_ready(gcc)?;
        match op {
            abi::CLOCK_INIT | abi::CLOCK_RUN => {
                idle_engine()?;
                let row = if op == abi::CLOCK_INIT { UART_7M3728 } else { UART_102M4 };
                qcom_platform::bt::program_rate(&mut Se6Rcg, row).map_err(common_error)?;
            }
            abi::QUIESCED => {
                quiescent()?;
                *state = Custody::Owner { process: Arc::downgrade(caller), clean: true };
            }
            _ => {}
        }
        Ok(())
    });
    result?;
    if let Some((base, len, flags)) = map {
        // No derived Memory capability. The mapping has no export rights and
        // cannot be copied into another process, including on fork.
        return caller.aspace.map_restricted(Arc::new(Memory::device(base, len)), 0, len, 0, flags, flags, 0);
    }
    Ok(0)
}
