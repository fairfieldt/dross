//! Fixed finite LUN0 READ10 GPT qualification. No writes or boot LUNs.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
    println!("ufs-gpt-check: retaining DMA ownership until finite boot reset");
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
        probe::{CONTROL_BYTES, Probe},
    };
    let boot = Bootstrap::read(handle).expect("UFS SCSI bootstrap");
    if boot.handle("resource/qcom-ufs-power").is_none()
        || boot.handle("resource/qcom-ufs-regs").is_none()
        || boot.handle("resource/qcom-ufs-dma").is_none()
        || boot.value_u64("qcom-ufs-dma-group").is_none()
        || boot.value_u64("qcom-ufs-dma-granule") != Some(4096)
    {
        println!("ufs-gpt-check: missing exact power/MMIO/SMMU bootstrap; no takeover");
        return 1;
    }
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-gpt-check: power/MMIO refused {e:?}");
            return 1;
        }
    };
    println!("ufs-gpt-check: power/stop lease held; requesting scoped SMMU");
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-gpt-check: SMMU refused {e:?}; no DMA requests");
            return 1;
        }
    };
    println!("ufs-gpt-check: SMMU admitted; allocating8KiB control");
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-gpt-check: control allocation refused {e:?}; no DMA requests");
            return 1;
        }
    };
    let mut probe = match Probe::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-gpt-check: list admission failed {e:?}");
            retain_until_reset()
        }
    };
    println!("ufs-gpt-check: fixed LUN0 INQUIRY and READ CAPACITY");
    let identification = probe.identify_lun0();
    if let Ok(v) = &identification {
        let vendor = core::str::from_utf8(&v.inquiry[8..16])
            .unwrap_or("?")
            .trim();
        let product = core::str::from_utf8(&v.inquiry[16..32])
            .unwrap_or("?")
            .trim();
        println!(
            "ufs-gpt-check: INQUIRY type={} vendor={vendor} product={product}",
            v.inquiry[0]
        );
        println!(
            "ufs-gpt-check: LUN0 blocks={} block-bytes={}",
            v.blocks, v.block_bytes
        );
    }
    let gpt = if identification.is_ok() { probe.read_gpt_lun0() } else { Err(ufsd::Error::NotRunning) };
    if let Ok(v) = &gpt {
        println!("ufs-gpt-check: both GPT headers/entry CRCs matched; entries={} CRC={:08x}", v.header.entry_count, v.header.entries_crc);
        println!("ufs-gpt-check: usable={}..={} partitions={}", v.header.first_usable, v.header.last_usable, v.partitions.len());
        for p in v.partitions.iter().take(32) {
            println!("ufs-gpt-check: {} {}..={}", p.name, p.first, p.last);
        }
    }
    let complete_report = gpt.as_ref().is_ok_and(|v| v.partitions.len() <= 32);
    let stopped = probe.finish();
    println!("ufs-gpt-check: GPT={:?} lists={stopped:?}; read-only, no scratch selected", gpt.as_ref().map(|_| ()));

    if stopped.is_err() {
        retain_until_reset()
    }
    if complete_report { 0 } else { 1 }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("ufs-gpt-check: requires AArch64 SDM845");
    1
}
