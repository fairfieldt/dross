//! Fixed finite LUN0 OS identity inventory. No partition payload or media writes.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{println, sys, Handle};
dross_rt::main!(main);
struct HexGuid<'a>(&'a [u8; 16]);
impl core::fmt::Display for HexGuid<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}
fn retain_until_reset() -> ! {
    println!("retaining DMA ownership until finite boot reset");
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{
        hci::Hci,
        native::{sdm845_dma, Buffer, Registers},
        probe::{Probe, CONTROL_BYTES},
    };
    let boot = Bootstrap::read(handle).expect("UFS SCSI bootstrap");
    if boot.handle("resource/qcom-ufs-power").is_none()
        || boot.handle("resource/qcom-ufs-regs").is_none()
        || boot.handle("resource/qcom-ufs-dma").is_none()
        || boot.value_u64("qcom-ufs-dma-group").is_none()
        || boot.value_u64("qcom-ufs-dma-granule") != Some(4096)
    {
        println!("missing exact power/MMIO/SMMU bootstrap; no takeover");
        return 1;
    }
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("power/MMIO refused {e:?}");
            return 1;
        }
    };
    println!("power/stop lease held; requesting scoped SMMU");
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("SMMU refused {e:?}; no DMA requests");
            return 1;
        }
    };
    println!("SMMU admitted; allocating8KiB control");
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("control allocation refused {e:?}; no DMA requests");
            return 1;
        }
    };
    let mut probe = match Probe::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("list admission failed {e:?}");
            retain_until_reset()
        }
    };
    println!("fixed LUN0 INQUIRY and READ CAPACITY");
    let identification = probe.identify_lun0();
    if let Ok(v) = &identification {
        let vendor = core::str::from_utf8(&v.inquiry[8..16])
            .unwrap_or("?")
            .trim();
        let product = core::str::from_utf8(&v.inquiry[16..32])
            .unwrap_or("?")
            .trim();
        println!(
            "INQUIRY type={} vendor={vendor} product={product}",
            v.inquiry[0]
        );
        println!("LUN0 blocks={} block-bytes={}", v.blocks, v.block_bytes);
    }
    let gpt = if identification.is_ok() {
        probe.read_os_identities()
    } else {
        Err(ufsd::Error::NotRunning)
    };
    if let Ok(report) = &gpt {
        let v = &report.table;
        println!(
            "both GPT copies CRC matched; entries={} CRC={:08x}",
            v.header.entry_count, v.header.entries_crc
        );
        println!(
            "disk {} crc={:08x}",
            HexGuid(&v.header.disk),
            ufsd::gpt::crc32(&v.header.disk)
        );
        println!(
            "usable={}..={} partitions={}",
            v.header.first_usable,
            v.header.last_usable,
            v.partitions.len()
        );
        println!(
            "header CRC primary={:08x} backup={:08x}",
            report.header_crcs[0], report.header_crcs[1]
        );
        for candidate in &report.candidates {
            let p = &candidate.partition;
            let g = &candidate.identity;
            println!(
                "entry{} {} {}..={}",
                candidate.index, p.name, p.first, p.last
            );
            println!(
                "{} type {} crc={:08x}",
                p.name,
                HexGuid(&g.kind),
                ufsd::gpt::crc32(&g.kind)
            );
            println!(
                "{} id {} crc={:08x}",
                p.name,
                HexGuid(&g.unique),
                ufsd::gpt::crc32(&g.unique)
            );
            println!("{} attrs={:016x}", p.name, g.attributes);
        }
    }
    let complete_report = gpt.as_ref().is_ok_and(|v| v.candidates.len() == 2);
    let stopped = probe.finish();
    println!(
        "GPT={:?} lists={stopped:?}; OS metadata only; no payload or media writes",
        gpt.as_ref().map(|_| ())
    );

    if stopped.is_err() {
        retain_until_reset()
    }
    if complete_report {
        0
    } else {
        1
    }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("requires AArch64 SDM845");
    1
}
