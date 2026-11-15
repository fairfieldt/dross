//! Every LUN's GPT, read-only, as text: for each LUN its geometry and write-protect, both GPT copies checked, every
//! entry (name, extent, type GUID, attributes) and the usable runs no partition covers. Boot LUNs are refused from
//! their unit descriptor before anything is read from them. The probe's commands are read-only (`probe::GptSurvey`);
//! nothing is written to the medium. ufsd answers `storage/survey` with it (service.rs), for the `ufs-survey` tool.
use crate::{
    gpt,
    hci::Hardware,
    probe::{GptSurvey, SURVEY_LUNS},
};
use core::fmt::Write;
use dma_memory::DmaMemory;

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

/// Writes the report of every LUN to `out`, one line each fact. True if every LUN that isn't a boot LUN was read
/// whole. The caller finishes the probe.
pub fn report<H: Hardware, C: DmaMemory>(probe: &mut GptSurvey<H, C>, out: &mut dyn Write) -> bool {
    let mut complete = true;
    for lun in 0..SURVEY_LUNS {
        if probe.uncertain() || probe.select(lun).is_err() {
            complete = false;
            break;
        }
        let id = match probe.identify() {
            Ok(id) => id,
            Err(e) => {
                let _ = writeln!(out, "lun{lun} not read: {e:?}");
                continue;
            }
        };
        let bytes = id.blocks * u64::from(id.block_bytes);
        let _ = writeln!(
            out,
            "lun{lun} blocks={} block-bytes={} MiB={} write-protect={:?}",
            id.blocks,
            id.block_bytes,
            bytes >> 20,
            probe.write_protect()
        );
        let report = match probe.read_gpt() {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(out, "lun{lun} GPT refused: {e:?}");
                complete = false;
                continue;
            }
        };
        let h = &report.table.header;
        let _ = writeln!(
            out,
            "lun{lun} GPT both copies ok entries={} at={} usable={}..={} backup={} partitions={}",
            h.entry_count,
            h.entries_at,
            h.first_usable,
            h.last_usable,
            h.alternate,
            report.table.partitions.len()
        );
        for (p, g) in report.table.partitions.iter().zip(&report.identities) {
            let _ = writeln!(
                out,
                "lun{lun} {} {}..={} MiB={} type={} attrs={:016x}",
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
            let _ = writeln!(out, "lun{lun} free none");
        }
        for (first, last) in free {
            let blocks = last - first + 1;
            let _ = writeln!(out, "lun{lun} free {first}..={last} blocks={blocks} KiB={}", (blocks * u64::from(id.block_bytes)) >> 10);
        }
    }
    complete
}
