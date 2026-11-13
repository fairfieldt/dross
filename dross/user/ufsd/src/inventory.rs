//! The fixed LUN5 metadata/GPT report, for the standalone checker and for a process that already owns the Apps/UFS
//! domain (dwc3d, which then prints it over its USB console). No NV payload or media writes.
use crate::{
    hci::Hci,
    native::{Buffer, Registers},
    probe::{CONTROL_BYTES, NvInventory},
};
use dross_rt::pci::DmaSpace;
use dross_rt::println;

struct HexGuid<'a>(&'a [u8; 16]);
impl core::fmt::Display for HexGuid<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// How the report ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every partition listed and the request lists stopped.
    Complete,
    /// The lists stopped, but the report is missing or partial.
    Incomplete,
    /// The controller may still own DMA memory: keep the domain and its memory until reset.
    Retain,
}

/// `registers` holds the UFS lease (`Registers::sdm845`); `space` is the Apps/UFS domain that lease's holder installed.
pub fn lun5(registers: Registers, space: &mut DmaSpace) -> Outcome {
    println!("allocating 8 KiB control");
    let control = match Buffer::new(space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("control allocation refused {e:?}; no DMA requests");
            return Outcome::Incomplete;
        }
    };
    let mut probe = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("list admission failed {e:?}");
            return Outcome::Retain;
        }
    };
    println!("fixed LUN5 INQUIRY and READ CAPACITY");
    let identification = probe.identify();
    if let Ok(v) = &identification {
        let vendor = core::str::from_utf8(&v.inquiry[8..16]).unwrap_or("?").trim();
        let product = core::str::from_utf8(&v.inquiry[16..32]).unwrap_or("?").trim();
        println!("INQUIRY type={} vendor={vendor} product={product}", v.inquiry[0]);
        println!("LUN5 blocks={} block-bytes={}", v.blocks, v.block_bytes);
    }
    let gpt = if identification.is_ok() { probe.read_gpt() } else { Err(crate::Error::NotRunning) };
    if let Ok(report) = &gpt {
        let v = &report.table;
        println!("both GPT copies CRC matched; entries={} CRC={:08x}", v.header.entry_count, v.header.entries_crc);
        println!("disk {} crc={:08x}", HexGuid(&v.header.disk), crate::gpt::crc32(&v.header.disk));
        println!("usable={}..={} partitions={}", v.header.first_usable, v.header.last_usable, v.partitions.len());
        for (p, g) in v.partitions.iter().zip(&report.identities).take(32) {
            println!("{} {}..={}", p.name, p.first, p.last);
            println!("{} type {} crc={:08x}", p.name, HexGuid(&g.kind), crate::gpt::crc32(&g.kind));
            println!("{} id {} crc={:08x}", p.name, HexGuid(&g.unique), crate::gpt::crc32(&g.unique));
            println!("{} attrs={:016x}", p.name, g.attributes);
        }
    }
    let complete = gpt.as_ref().is_ok_and(|v| v.table.partitions.len() <= 32);
    let stopped = probe.finish();
    println!("GPT={:?} lists={stopped:?}; metadata only; no NV payload or media writes", gpt.as_ref().map(|_| ()));
    match (stopped.is_ok(), complete) {
        (false, _) => Outcome::Retain,
        (true, true) => Outcome::Complete,
        (true, false) => Outcome::Incomplete,
    }
}
