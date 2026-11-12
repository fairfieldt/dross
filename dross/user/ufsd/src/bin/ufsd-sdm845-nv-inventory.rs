//! Fixed finite LUN5 metadata/GPT qualification. No NV payload or media writes.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
    println!("ufs-nv-inventory: retaining DMA ownership until finite boot reset");
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{
        hci::Hci,
        native::{Buffer, Registers, sdm845_dma},
        probe::{CONTROL_BYTES, NvInventory},
    };
    let boot = Bootstrap::read(handle).expect("UFS SCSI bootstrap");
    if boot.handle("resource/qcom-ufs-power").is_none()
        || boot.handle("resource/qcom-ufs-regs").is_none()
        || boot.handle("resource/qcom-ufs-dma").is_none()
        || boot.value_u64("qcom-ufs-dma-group").is_none()
        || boot.value_u64("qcom-ufs-dma-granule") != Some(4096)
    {
        println!("ufs-nv-inventory: missing exact power/MMIO/SMMU bootstrap; no takeover");
        return 1;
    }
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-nv-inventory: power/MMIO refused {e:?}");
            return 1;
        }
    };
    println!("ufs-nv-inventory: power/stop lease held; requesting scoped SMMU");
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-nv-inventory: SMMU refused {e:?}; no DMA requests");
            return 1;
        }
    };
    println!("ufs-nv-inventory: SMMU admitted; allocating8KiB control");
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-nv-inventory: control allocation refused {e:?}; no DMA requests");
            return 1;
        }
    };
    let mut probe = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-nv-inventory: list admission failed {e:?}");
            retain_until_reset()
        }
    };
    println!("ufs-nv-inventory: fixed LUN5 INQUIRY and READ CAPACITY");
    let identification = probe.identify();
    if let Ok(v) = &identification {
        let vendor = core::str::from_utf8(&v.inquiry[8..16])
            .unwrap_or("?")
            .trim();
        let product = core::str::from_utf8(&v.inquiry[16..32])
            .unwrap_or("?")
            .trim();
        println!(
            "ufs-nv-inventory: INQUIRY type={} vendor={vendor} product={product}",
            v.inquiry[0]
        );
        println!(
            "ufs-nv-inventory: LUN5 blocks={} block-bytes={}",
            v.blocks, v.block_bytes
        );
    }
    let gpt = if identification.is_ok() { probe.read_gpt() } else { Err(ufsd::Error::NotRunning) };
    if let Ok(report) = &gpt {
        let v = &report.table;
        println!("ufs-nv-inventory: both GPT copies CRC matched; entries={} CRC={:08x}", v.header.entry_count, v.header.entries_crc);
        println!("ufs-nv-inventory: disk GUID raw {:02x?}", v.header.disk);
        println!("ufs-nv-inventory: usable={}..={} partitions={}", v.header.first_usable, v.header.last_usable, v.partitions.len());
        for (p,g) in v.partitions.iter().zip(&report.identities).take(32) {
            println!("ufs-nv-inventory: {} {}..={}", p.name, p.first, p.last);
            println!("ufs-nv-inventory: type raw {:02x?}", g.kind);
            println!("ufs-nv-inventory: unique raw {:02x?} attrs={:016x}", g.unique,g.attributes);
        }
    }
    let complete_report = gpt.as_ref().is_ok_and(|v| v.table.partitions.len() <= 32);
    let stopped = probe.finish();
    println!("ufs-nv-inventory: GPT={:?} lists={stopped:?}; metadata only; no NV payload or media writes", gpt.as_ref().map(|_| ()));

    if stopped.is_err() {
        retain_until_reset()
    }
    if complete_report { 0 } else { 1 }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("ufs-nv-inventory: requires AArch64 SDM845");
    1
}
