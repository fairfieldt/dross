//! What keeps a phone's firmware out of reach. A wrong write can destroy `persist` or boot firmware, and those sit
//! behind the same controller, so this is deliberately stricter than anything else in the driver:
//!
//! - There is no default. A LUN and a partition name must be given, and a whole LUN can't be asked for.
//! - A LUN marked for booting is refused from its unit descriptor, before anything is read from it.
//! - A LUN whose GPT names boot firmware or modem state is refused whatever partition was asked for.
//! - Only a partition named `userdata` can be written, and then only with `writable` given.
//! - Either copy of the GPT being unsound refuses the LUN: no bound it states could be believed.
//!
//! `Disk` is the only way to reach a block from outside the crate. It checks a request against its view, and the gate in
//! ufs.rs checks the CDB again, knowing the fence the view set and nothing else about how the request got there. The names
//! come from LineageOS's firmware list and ABL's critical partitions; check them against a real table in Phase 3.
use crate::gpt::{self, GptError, Partition};
use crate::hci::Hardware;
use crate::ufs::{Fence, Ufs, WINDOW_BYTES};
use crate::{Error, Refusal, Result};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dma_memory::DmaMemory;

/// The only name a write can ever reach.
const WRITABLE: &str = "userdata";

/// A LUN holding any of these is not touched again: boot chain and modem state, none of it replaceable from an image alone.
/// Exact, once lower case and without a slot suffix.
const LUN_FORBIDDEN: &[&str] = &[
    "abl",
    "aop",
    "bootloader",
    "cdt",
    "cmnlib",
    "cmnlib64",
    "ddr",
    "devcfg",
    "devinfo",
    "fsc",
    "fsg",
    "hyp",
    "keymaster",
    "pmic",
    "qupfw",
    "rpm",
    "sdi",
    "storsec",
    "tz",
];
/// The same, with any ending.
const LUN_FORBIDDEN_PREFIXES: &[&str] = &["xbl", "modemst"];
/// May share a LUN with `userdata`, but are never served themselves.
const PARTITION_FORBIDDEN: &[&str] = &[
    "bluetooth",
    "boot",
    "dsp",
    "dtbo",
    "frp",
    "keystore",
    "logo",
    "mdtp",
    "mdtpsecapp",
    "misc",
    "modem",
    "oem_stanvbk",
    "op1",
    "param",
    "partition",
    "persist",
    "ssd",
    "system",
    "vbmeta",
    "vendor",
];
const PARTITION_FORBIDDEN_PREFIXES: &[&str] = &["fw_"];

/// The one exception to the refusals above, approved for phone-modemd on
/// 2026-11-12 because a normal OS reads its modem firmware from the active
/// slot's `modem` partition rather than from its boot image: `probe::ModemFirmware`
/// may read LUN 4's GPT once and then only `modem_<active slot>`, through a
/// probe that has no write, unmap, format or other data-changing command at all.
/// It is not a served view: `choose` and `Disk` still refuse LUN 4 and `modem`.
pub const MODEM_FIRMWARE_EXCEPTION: (u8, &str) = (crate::probe::FIRMWARE_LUN, "modem");

/// Lower case without an A/B slot suffix.
fn normal(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match lower.strip_suffix("_a").or(lower.strip_suffix("_b")) {
        Some(base) => base.to_string(),
        None => lower,
    }
}

/// Whether a LUN holding this partition must be refused.
pub fn forbids_lun(name: &str) -> bool {
    let base = normal(name);
    LUN_FORBIDDEN.contains(&base.as_str()) || LUN_FORBIDDEN_PREFIXES.iter().any(|prefix| base.starts_with(prefix))
}

/// Whether this partition may never be served, wherever it is.
pub fn forbids_partition(name: &str) -> bool {
    let base = normal(name);
    forbids_lun(name)
        || PARTITION_FORBIDDEN.contains(&base.as_str())
        || PARTITION_FORBIDDEN_PREFIXES.iter().any(|prefix| base.starts_with(prefix))
}

/// What was asked for at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub lun: u8,
    pub partition: String,
    /// `block-start` and `block-count`, in the logical unit's blocks: a part of the partition to serve instead of all of it.
    pub range: Option<(u64, u64)>,
    pub writable: bool,
}

impl Selection {
    /// From the bootstrap's values, unparsed. Anything missing or strange is a refusal, not a default.
    pub fn from_values(
        lun: Option<&str>,
        partition: Option<&str>,
        start: Option<&str>,
        count: Option<&str>,
        writable: Option<&str>,
    ) -> Result<Selection> {
        let refuse = |what| Error::Refused(Refusal::BadValue(what));
        let (Some(lun), Some(partition)) = (lun, partition) else {
            return Err(Error::Refused(Refusal::NotConfigured));
        };
        let lun: u8 = lun.parse().map_err(|_| refuse("lun"))?;
        // Beyond this are the well known logical units, such as RPMB and boot.
        if lun >= 32 {
            return Err(refuse("lun"));
        }
        if partition.is_empty() {
            return Err(refuse("partition"));
        }
        let range = match (start, count) {
            (None, None) => None,
            (Some(start), Some(count)) => {
                let start: u64 = start.parse().map_err(|_| refuse("block-start"))?;
                let count: u64 = count.parse().map_err(|_| refuse("block-count"))?;
                if count == 0 || start.checked_add(count).is_none() {
                    return Err(refuse("block-count"));
                }
                Some((start, count))
            }
            _ => return Err(refuse("block-start and block-count go together")),
        };
        let writable = match writable {
            None | Some("0") => false,
            Some("1") => true,
            Some(_) => return Err(refuse("writable")),
        };
        Ok(Selection { lun, partition: partition.to_string(), range, writable })
    }
}

/// What a table and a selection allow: the blocks first..end of the logical unit. Pure, so that it can be tested hard.
pub fn choose(partitions: &[Partition], selection: &Selection) -> core::result::Result<(u64, u64), Refusal> {
    if let Some(firmware) = partitions.iter().find(|partition| forbids_lun(&partition.name)) {
        return Err(Refusal::FirmwareOnLun(firmware.name.clone()));
    }
    let name = &selection.partition;
    if forbids_partition(name) {
        return Err(Refusal::ForbiddenPartition(name.clone()));
    }
    if selection.writable && name != WRITABLE {
        return Err(Refusal::NotWritable(name.clone()));
    }
    let mut named = partitions.iter().filter(|partition| partition.name == *name);
    let Some(partition) = named.next() else {
        return Err(Refusal::NotInGpt(name.clone()));
    };
    if named.next().is_some() {
        return Err(Refusal::AmbiguousName(name.clone()));
    }
    let end = partition.last.checked_add(1).ok_or(Refusal::BadRange)?;
    match selection.range {
        None => Ok((partition.first, end)),
        Some((start, count)) => match start.checked_add(count) {
            Some(range_end) if count != 0 && start >= partition.first && range_end <= end => Ok((start, range_end)),
            _ => Err(Refusal::BadRange),
        },
    }
}

/// The served range, in the logical unit's blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub lun: u8,
    pub first: u64,
    pub blocks: u64,
    pub block_size: u32,
    pub writable: bool,
}

/// The driver as anything outside this crate sees it: blocks of one view, numbered from zero.
pub struct Disk<H: Hardware, C: DmaMemory, W: DmaMemory> {
    ufs: Ufs<H, C, W>,
    view: View,
    /// The LUN's whole table, for the log.
    pub partitions: Vec<Partition>,
}

impl<H: Hardware, C: DmaMemory, W: DmaMemory> Disk<H, C, W> {
    /// Identifies what was asked for and fixes the view, or refuses. Either way nothing has been written.
    #[allow(clippy::result_large_err)]
    pub fn open(mut ufs: Ufs<H, C, W>, selection: &Selection) -> core::result::Result<Self, (Ufs<H, C, W>, Error)> {
        match Self::select(&mut ufs, selection) {
            Ok((view, partitions)) => Ok(Disk { ufs, view, partitions }),
            Err(error) => Err((ufs, error)),
        }
    }

    fn select(ufs: &mut Ufs<H, C, W>, selection: &Selection) -> Result<(View, Vec<Partition>)> {
        let refuse = |refusal| Error::Refused(refusal);
        let lun = selection.lun;
        // All of this comes from the descriptor, before the LUN itself has been asked anything.
        let unit = ufs.unit_info(lun).map_err(|error| match error {
            Error::Query(_) | Error::Ocs(_) => refuse(Refusal::NoSuchLun),
            other => other,
        })?;
        if !unit.enabled {
            return Err(refuse(Refusal::LunDisabled));
        }
        if unit.boot_lun != 0 {
            return Err(refuse(Refusal::BootLun(unit.boot_lun)));
        }
        if selection.writable && unit.write_protect != 0 {
            return Err(refuse(Refusal::LunWriteProtected));
        }
        if !unit.block_size.is_power_of_two() || !(512..=4096).contains(&unit.block_size) {
            return Err(refuse(Refusal::Geometry));
        }
        if !ufs.report_luns()?.contains(&lun) {
            return Err(refuse(Refusal::NoSuchLun));
        }
        ufs.begin_probe(lun)?;
        ufs.wait_ready()?;
        if ufs.inquiry()? != 0 {
            return Err(refuse(Refusal::NotDisk));
        }
        let (blocks, block_size) = ufs.read_capacity()?.ok_or(refuse(Refusal::Geometry))?;
        if (blocks, block_size) != (unit.blocks, unit.block_size) {
            return Err(refuse(Refusal::Geometry));
        }
        ufs.set_capacity(blocks, block_size)?;
        let partitions = read_table(ufs, blocks, block_size)?;
        let (first, end) = choose(&partitions, selection).map_err(refuse)?;
        ufs.open_fence(Fence { lun, first, end, block_size, writable: selection.writable })?;
        // The client will map this, and it has seen only tables so far: nothing from outside the view goes with it.
        ufs.window().write(0, &alloc::vec![0; WINDOW_BYTES]);
        Ok((View { lun, first, blocks: end - first, block_size, writable: selection.writable }, partitions))
    }

    pub fn view(&self) -> &View {
        &self.view
    }
    pub fn window(&self) -> &W {
        self.ufs.window()
    }
    pub fn poisoned(&self) -> bool {
        self.ufs.poisoned()
    }

    /// Where a request's blocks are in the logical unit, if all of them are in the view and fit the window.
    fn locate(&self, lba: u64, count: u32) -> Result<u64> {
        let bytes = (count as u64).checked_mul(self.view.block_size as u64);
        let end = lba.checked_add(count as u64);
        match (bytes, end) {
            (Some(bytes), Some(end)) if count != 0 && bytes <= WINDOW_BYTES as u64 && end <= self.view.blocks => {
                self.view.first.checked_add(lba).ok_or(Error::OutOfRange)
            }
            _ => Err(Error::OutOfRange),
        }
    }

    /// Reads blocks of the view into the start of the window.
    pub fn read(&mut self, lba: u64, count: u32) -> Result<()> {
        let at = self.locate(lba, count)?;
        self.ufs.read_blocks(at, count)
    }

    /// Writes blocks of the view from the start of the window.
    pub fn write(&mut self, lba: u64, count: u32) -> Result<()> {
        let at = self.locate(lba, count)?;
        if !self.view.writable {
            return Err(Error::ReadOnly);
        }
        self.ufs.write_blocks(at, count)
    }

    /// Asks for what was written to reach stable storage. An error means it may not have.
    pub fn flush(&mut self) -> Result<()> {
        self.ufs.synchronize()
    }

    /// Stops the controller. Ok means nothing it was given can be in use any more.
    pub fn stop(&mut self) -> Result<()> {
        self.ufs.stop()
    }

    /// Back to the parts, with the controller running. The next owner's gate starts closed again.
    pub fn into_parts(self) -> (crate::hci::Hci<H>, C, W) {
        self.ufs.into_parts()
    }
}

/// Reads and checks both copies of the table. Refuses rather than repairing, or using either alone.
fn read_table<H: Hardware, C: DmaMemory, W: DmaMemory>(ufs: &mut Ufs<H, C, W>, blocks: u64, block_size: u32) -> Result<Vec<Partition>> {
    let bad = |error: GptError| Error::Refused(Refusal::BadGpt(error));
    let last = blocks.checked_sub(1).ok_or(bad(GptError::Location))?;
    let primary = gpt::parse_header(&read_bytes(ufs, 1, 1, block_size)?, 1, blocks, block_size).map_err(bad)?;
    let table = read_bytes(ufs, primary.entries_at, primary.entries_blocks(block_size), block_size)?;
    let partitions = gpt::parse_entries(&table, &primary).map_err(bad)?;
    let backup = gpt::parse_header(&read_bytes(ufs, last, 1, block_size)?, last, blocks, block_size).map_err(bad)?;
    gpt::check_copies(&primary, &backup, blocks).map_err(bad)?;
    let table = read_bytes(ufs, backup.entries_at, backup.entries_blocks(block_size), block_size)?;
    gpt::parse_entries(&table, &backup).map_err(bad)?;
    Ok(partitions)
}

fn read_bytes<H: Hardware, C: DmaMemory, W: DmaMemory>(ufs: &mut Ufs<H, C, W>, lba: u64, count: u32, block_size: u32) -> Result<Vec<u8>> {
    ufs.read_blocks(lba, count)?;
    let mut bytes = alloc::vec![0; count as usize * block_size as usize];
    ufs.window().read(0, &mut bytes);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, first: u64, last: u64) -> Partition {
        Partition { name: name.into(), first, last }
    }

    fn select(name: &str, writable: bool) -> Selection {
        Selection { lun: 0, partition: name.into(), range: None, writable }
    }

    #[test]
    fn the_modem_firmware_exception_serves_nothing() {
        // The exception is a read path of its own; as a served view, LUN 4 and
        // `modem` stay refused exactly as before.
        let lun4 = [part("abl_a", 6, 9), part("modem_a", 10, 59), part("modem_b", 60, 99)];
        for name in ["modem_a", "modem_b"] {
            assert!(forbids_partition(name));
            assert_eq!(choose(&lun4, &select(name, false)), Err(Refusal::FirmwareOnLun("abl_a".into())));
            assert_eq!(choose(&[part(name, 10, 59)], &select(name, false)), Err(Refusal::ForbiddenPartition(name.into())));
        }
        assert_eq!(MODEM_FIRMWARE_EXCEPTION, (4, "modem"));
    }

    #[test]
    fn nothing_starts_without_both_a_lun_and_a_partition() {
        let none = None;
        let not_configured = Err(Error::Refused(Refusal::NotConfigured));
        assert_eq!(Selection::from_values(none, none, none, none, none), not_configured);
        assert_eq!(Selection::from_values(Some("0"), none, none, none, none), not_configured);
        assert_eq!(Selection::from_values(none, Some("userdata"), none, none, none), not_configured);
        assert_eq!(Selection::from_values(none, none, Some("0"), Some("8"), Some("1")), not_configured);
    }

    #[test]
    fn strange_values_are_refused() {
        let refused = |what| Err(Error::Refused(Refusal::BadValue(what)));
        let build = |lun, partition, start, count, writable| Selection::from_values(Some(lun), Some(partition), start, count, writable);
        for lun in ["32", "128", "196", "208", "-1", "0x0", "", "zero"] {
            assert_eq!(build(lun, "userdata", None, None, None), refused("lun"), "{lun}");
        }
        assert_eq!(build("0", "", None, None, None), refused("partition"));
        assert_eq!(build("0", "userdata", Some("1"), None, None), refused("block-start and block-count go together"));
        assert_eq!(build("0", "userdata", None, Some("1"), None), refused("block-start and block-count go together"));
        assert_eq!(build("0", "userdata", Some("x"), Some("1"), None), refused("block-start"));
        assert_eq!(build("0", "userdata", Some("1"), Some("x"), None), refused("block-count"));
        assert_eq!(build("0", "userdata", Some("1"), Some("0"), None), refused("block-count"));
        assert_eq!(build("0", "userdata", Some("18446744073709551615"), Some("2"), None), refused("block-count"));
        assert_eq!(build("0", "userdata", None, None, Some("yes")), refused("writable"));
        assert_eq!(build("0", "userdata", None, None, Some("")), refused("writable"));
    }

    #[test]
    fn values_parse_and_writing_is_off_unless_asked() {
        let selection = Selection::from_values(Some("3"), Some("userdata"), Some("100"), Some("8"), None).unwrap();
        assert_eq!(selection, Selection { lun: 3, partition: "userdata".into(), range: Some((100, 8)), writable: false });
        assert!(Selection::from_values(Some("0"), Some("userdata"), None, None, Some("1")).unwrap().writable);
        assert!(!Selection::from_values(Some("0"), Some("userdata"), None, None, Some("0")).unwrap().writable);
    }

    #[test]
    fn forbidden_lun_names_in_every_form() {
        for name in [
            "xbl_a",
            "xbl_b",
            "xbl_config_a",
            "xbl_config_b",
            "XBL_A",
            "xbl",
            "abl",
            "abl_a",
            "abl_b",
            "ABL_A",
            "modemst1",
            "modemst2",
            "MODEMST1",
            "fsg",
            "fsc",
            "tz_a",
            "hyp_b",
            "aop_a",
            "cdt",
            "ddr",
            "devcfg_a",
            "keymaster_a",
            "cmnlib_a",
            "cmnlib64_b",
            "qupfw_a",
            "storsec_b",
        ] {
            assert!(forbids_lun(name), "{name}");
            assert!(forbids_partition(name), "{name}");
        }
    }

    #[test]
    fn forbidden_partition_names_that_may_share_a_lun() {
        for name in [
            "persist",
            "PERSIST",
            "persist_a",
            "boot_a",
            "boot_b",
            "dtbo_a",
            "vbmeta_a",
            "system_a",
            "vendor_b",
            "modem_a",
            "dsp_a",
            "frp",
            "misc",
            "ssd",
            "LOGO_a",
            "oem_stanvbk_a",
            "fw_4j1ed_a",
            "keystore",
            "op1",
            "param",
        ] {
            assert!(forbids_partition(name), "{name}");
            assert!(!forbids_lun(name), "{name}");
        }
    }

    #[test]
    fn ordinary_names_are_not_forbidden_by_accident() {
        for name in ["userdata", "scratch", "table", "able", "xb", "tzz", "hype", "modems", "persistent", "bootstrap", "a", "_a"] {
            assert!(!forbids_lun(name), "{name}");
        }
        assert!(!forbids_partition("userdata"));
    }

    #[test]
    fn a_lun_holding_firmware_is_refused_whatever_was_asked_for() {
        for firmware in ["xbl_a", "abl_b", "modemst2", "tz_a"] {
            let table = [part("userdata", 10, 20), part(firmware, 30, 40)];
            for writable in [false, true] {
                assert_eq!(choose(&table, &select("userdata", writable)), Err(Refusal::FirmwareOnLun(firmware.into())));
            }
        }
    }

    #[test]
    fn userdata_next_to_persist_gets_exactly_its_own_blocks() {
        let table = [part("persist", 10, 19), part("userdata", 20, 99), part("misc", 100, 110)];
        assert_eq!(choose(&table, &select("userdata", true)), Ok((20, 100)));
        assert_eq!(choose(&table, &select("persist", false)), Err(Refusal::ForbiddenPartition("persist".into())));
        assert_eq!(choose(&table, &select("persist", true)), Err(Refusal::ForbiddenPartition("persist".into())));
        assert_eq!(choose(&table, &select("misc", false)), Err(Refusal::ForbiddenPartition("misc".into())));
    }

    #[test]
    fn only_userdata_can_be_written() {
        let table = [part("scratch", 10, 19)];
        assert_eq!(choose(&table, &select("scratch", false)), Ok((10, 20)));
        assert_eq!(choose(&table, &select("scratch", true)), Err(Refusal::NotWritable("scratch".into())));
    }

    #[test]
    fn the_name_must_be_exact_and_unique() {
        let table = [part("userdata", 10, 19)];
        assert_eq!(choose(&table, &select("USERDATA", false)), Err(Refusal::NotInGpt("USERDATA".into())));
        assert_eq!(choose(&table, &select("userdata2", false)), Err(Refusal::NotInGpt("userdata2".into())));
        assert_eq!(choose(&[], &select("userdata", false)), Err(Refusal::NotInGpt("userdata".into())));
        let doubled = [part("userdata", 10, 19), part("userdata", 20, 29)];
        assert_eq!(choose(&doubled, &select("userdata", false)), Err(Refusal::AmbiguousName("userdata".into())));
    }

    #[test]
    fn a_range_must_lie_within_the_partition() {
        let table = [part("persist", 10, 19), part("userdata", 20, 99)];
        let with = |start, count| {
            let mut selection = select("userdata", true);
            selection.range = Some((start, count));
            choose(&table, &selection)
        };
        assert_eq!(with(20, 80), Ok((20, 100)));
        assert_eq!(with(90, 10), Ok((90, 100)));
        assert_eq!(with(19, 1), Err(Refusal::BadRange));
        assert_eq!(with(19, 2), Err(Refusal::BadRange));
        assert_eq!(with(90, 11), Err(Refusal::BadRange));
        assert_eq!(with(100, 1), Err(Refusal::BadRange));
        assert_eq!(with(20, 0), Err(Refusal::BadRange));
        assert_eq!(with(u64::MAX, 1), Err(Refusal::BadRange));
        assert_eq!(with(u64::MAX - 5, 10), Err(Refusal::BadRange));
    }
}
