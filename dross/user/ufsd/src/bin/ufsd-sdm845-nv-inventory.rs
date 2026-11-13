//! Fixed finite LUN5 metadata/GPT qualification. No NV payload or media writes.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
struct HexGuid<'a>(&'a [u8;16]);
impl core::fmt::Display for HexGuid<'_> {
    fn fmt(&self,f:&mut core::fmt::Formatter<'_>)->core::fmt::Result {
        for b in self.0 { write!(f,"{b:02x}")?; }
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
/// `%hold-until-ms`: keep this process, and the Apps/UFS domain it installed, until that boot-clock time, because a USB
/// console's SMMU bank sits beside that domain. At most 14 s, so it ends before the probe watchdog's bark.
fn hold(boot: &dross_rt::bootstrap::Bootstrap) {
    if let Some(ms) = boot.value_u64("hold-until-ms").filter(|&ms| ms <= 14_000) {
        while sys::clock() / 1_000_000 < ms {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
        }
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
    let mut probe = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("list admission failed {e:?}");
            retain_until_reset()
        }
    };
    println!("fixed LUN5 INQUIRY and READ CAPACITY");
    let identification = probe.identify();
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
        println!(
            "LUN5 blocks={} block-bytes={}",
            v.blocks, v.block_bytes
        );
    }
    let gpt = if identification.is_ok() { probe.read_gpt() } else { Err(ufsd::Error::NotRunning) };
    if let Ok(report) = &gpt {
        let v = &report.table;
        println!("both GPT copies CRC matched; entries={} CRC={:08x}", v.header.entry_count, v.header.entries_crc);
        println!("disk {} crc={:08x}", HexGuid(&v.header.disk),ufsd::gpt::crc32(&v.header.disk));
        println!("usable={}..={} partitions={}", v.header.first_usable, v.header.last_usable, v.partitions.len());
        for (p,g) in v.partitions.iter().zip(&report.identities).take(32) {
            println!("{} {}..={}", p.name, p.first, p.last);
            println!("{} type {} crc={:08x}",p.name,HexGuid(&g.kind),ufsd::gpt::crc32(&g.kind));
            println!("{} id {} crc={:08x}",p.name,HexGuid(&g.unique),ufsd::gpt::crc32(&g.unique));
            println!("{} attrs={:016x}",p.name,g.attributes);
        }
    }
    let complete_report = gpt.as_ref().is_ok_and(|v| v.table.partitions.len() <= 32);
    let stopped = probe.finish();
    println!("GPT={:?} lists={stopped:?}; metadata only; no NV payload or media writes", gpt.as_ref().map(|_| ()));

    if stopped.is_err() {
        retain_until_reset()
    }
    hold(&boot);
    if complete_report { 0 } else { 1 }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("requires AArch64 SDM845");
    1
}
