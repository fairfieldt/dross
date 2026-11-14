//! Every LUN's GPT, read-only, for choosing where Dross's own partition goes: for each LUN its geometry and
//! write-protect, both GPT copies checked, every entry (name, extent, type GUID, attributes) and the usable runs no
//! partition covers. Boot LUNs are refused from their unit descriptor before anything is read from them. The probe's
//! commands are read-only (`probe::GptSurvey`); no media writes.
use crate::{
    gpt,
    hci::Hci,
    inventory::Outcome,
    native::{Buffer, Registers},
    probe::{CONTROL_BYTES, GptSurvey, SURVEY_LUNS},
};
use dross_rt::pci::DmaSpace;
use dross_rt::println;

struct Guid<'a>(&'a [u8; 16]);
impl core::fmt::Display for Guid<'_> {
    /// Mixed-endian text form, as `sgdisk` and Android tools print type GUIDs.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let g = self.0;
        write!(f, "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-", g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6])?;
        write!(f, "{:02x}{:02x}-", g[8], g[9])?;
        g[10..].iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// `registers` holds the UFS lease; `space` is the Apps/UFS domain its holder installed.
pub fn all_luns(registers: Registers, space: &mut DmaSpace) -> Outcome {
    let control = match Buffer::new(space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("survey: control allocation refused {e:?}; no DMA requests");
            return Outcome::Incomplete;
        }
    };
    let mut probe = match GptSurvey::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("survey: list admission failed {e:?}");
            return Outcome::Retain;
        }
    };
    let mut complete = true;
    for lun in 0..SURVEY_LUNS {
        if probe.uncertain() || probe.select(lun).is_err() {
            complete = false;
            break;
        }
        let id = match probe.identify() {
            Ok(id) => id,
            Err(e) => {
                println!("survey: lun{lun} not read: {e:?}");
                continue;
            }
        };
        let bytes = id.blocks * u64::from(id.block_bytes);
        println!(
            "survey: lun{lun} blocks={} block-bytes={} MiB={} write-protect={:?}",
            id.blocks,
            id.block_bytes,
            bytes >> 20,
            probe.write_protect()
        );
        let report = match probe.read_gpt() {
            Ok(v) => v,
            Err(e) => {
                println!("survey: lun{lun} GPT refused: {e:?}");
                complete = false;
                continue;
            }
        };
        let h = &report.table.header;
        println!(
            "survey: lun{lun} GPT both copies ok entries={} at={} usable={}..={} backup={} partitions={}",
            h.entry_count,
            h.entries_at,
            h.first_usable,
            h.last_usable,
            h.alternate,
            report.table.partitions.len()
        );
        for (p, g) in report.table.partitions.iter().zip(&report.identities) {
            println!(
                "survey: lun{lun} {} {}..={} MiB={} type={} attrs={:016x}",
                p.name,
                p.first,
                p.last,
                ((p.last - p.first + 1) * u64::from(id.block_bytes)) >> 20,
                Guid(&g.kind),
                g.attributes
            );
        }
        let free = gpt::free_extents(h, &report.table.partitions);
        if free.is_empty() {
            println!("survey: lun{lun} free none");
        }
        for (first, last) in free {
            let blocks = last - first + 1;
            println!(
                "survey: lun{lun} free {first}..={last} blocks={blocks} KiB={}",
                (blocks * u64::from(id.block_bytes)) >> 10
            );
        }
    }
    let stopped = probe.finish();
    println!("survey: lists={stopped:?}; read-only, no media writes");
    match (stopped.is_ok(), complete) {
        (false, _) => Outcome::Retain,
        (true, true) => Outcome::Complete,
        (true, false) => Outcome::Incomplete,
    }
}
