//! The running A/B slot's boot marked successful, the one change this crate makes to a GPT.
//!
//! Qualcomm's bootloader (ABL) keeps each slot's state in bits 48-55 of the `boot_a` and `boot_b` GPT entries'
//! attributes: priority 48-49, active 50, retry count 51-53, successful 54, unbootable 55
//! (`PART_ATT_*` in QcomModulePkg/Include/Library/PartitionTableUpdate.h, CAF tag LA.UM.7.3.c25-02600-sdm845.0, the
//! branch the OnePlus 6/6T's ABL comes from; results/oneplus-6t/firmware/abl-findings.md section 7 reads the same bits
//! in the phone's own ABL). On each boot `FindBootableSlot` reads only `boot_<active slot>`: with the successful bit
//! clear it takes one from the retry count and writes the table back, and at zero it marks the slot unbootable and
//! starts the other. Android's boot control HAL stops that once a boot has come up: `mark_boot_successful` sets
//! `AB_PARTITION_ATTR_BOOT_SUCCESSFUL` (0x40 in attribute byte 6, so bit 54) in both GPT copies
//! (hardware/qcom/bootctrl boot_control.cpp `update_slot_attribute`, android11-release; linux-msm/qbootctl does the
//! same). The HAL sets it on every A/B partition of the slot; only `boot_<slot>`'s is ever read, and the phones' other
//! `_a` entries keep theirs from Android (`fastboot set_active` clears it on `boot_<slot>` alone), so this sets that
//! one bit and nothing else.
//!
//! It is pure: callers read both copies, ask `plan` for the new blocks, write them in `writes` order and read them
//! back. `plan` refuses unless the table is sound in both copies, has exactly one `boot_a` and one `boot_b`, the slot
//! asked for is the one the GPT says is active and is not unbootable.
use crate::gpt::{self, ENTRY_BYTES, GptError, Header};
use alloc::vec::Vec;

pub const ACTIVE: u64 = 1 << 50;
pub const RETRY_SHIFT: u32 = 51;
pub const SUCCESSFUL: u64 = 1 << 54;
pub const UNBOOTABLE: u64 = 1 << 55;

/// The retry count ABL has left for a slot, from its `boot_<slot>` attributes.
pub fn retries(attributes: u64) -> u64 {
    attributes >> RETRY_SHIFT & 7
}

/// One copy of the table as it is on the medium: its header block and its entry array blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub header_at: u64,
    pub header: Vec<u8>,
    pub entries: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkError {
    Table(GptError),
    /// The logical unit or block size is not usable.
    Geometry,
    /// The slot asked for is neither `a` nor `b`.
    NoSuchSlot,
    /// There is not exactly one `boot_a` and one `boot_b`.
    NoBootEntries,
    /// The GPT's active slot (exactly one of the two with the active bit) is not the slot asked for.
    NotActive,
    /// The slot is marked unbootable: ABL would not have started it, so the table is not what this boot came from.
    Unbootable,
}
impl From<GptError> for MarkError {
    fn from(e: GptError) -> Self {
        Self::Table(e)
    }
}

/// The table after the change, both copies, and the changed entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub primary: Copy,
    pub backup: Copy,
    /// Index of `boot_<slot>` in the entry array.
    pub index: usize,
    pub before: u64,
    pub after: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Ready(Mark),
    /// Already marked: nothing to write. `boot_<slot>`'s attributes.
    Done(u64),
}

fn entry(entries: &[u8], index: usize) -> &[u8] {
    &entries[index * ENTRY_BYTES as usize..][..ENTRY_BYTES as usize]
}
fn attributes(e: &[u8]) -> u64 {
    u64::from_le_bytes(e[48..56].try_into().unwrap())
}
fn named(e: &[u8], name: &str) -> bool {
    let mut units = name.encode_utf16().chain(core::iter::repeat(0));
    e[56..128].chunks_exact(2).all(|u| u16::from_le_bytes([u[0], u[1]]) == units.next().unwrap())
}
fn used(e: &[u8]) -> bool {
    e[..16].iter().any(|&b| b != 0)
}

/// Both copies checked as the probe checks them: headers at 1 and the last block, sound, agreeing, with identical
/// entry arrays. Returns the primary's header.
pub fn check_table(primary: &Copy, backup: &Copy, blocks: u64, block_bytes: u32) -> Result<Header, MarkError> {
    if block_bytes == 0 || blocks < 2 {
        return Err(MarkError::Geometry);
    }
    let p = gpt::parse_header(&primary.header, primary.header_at, blocks, block_bytes)?;
    let b = gpt::parse_header(&backup.header, backup.header_at, blocks, block_bytes)?;
    if primary.header_at != 1 || backup.header_at != blocks - 1 {
        return Err(GptError::Location.into());
    }
    gpt::check_copies(&p, &b, blocks)?;
    for (copy, header) in [(primary, &p), (backup, &b)] {
        if copy.header.len() != block_bytes as usize
            || copy.entries.len() != header.entries_blocks(block_bytes) as usize * block_bytes as usize
        {
            return Err(MarkError::Geometry);
        }
    }
    gpt::parse_entries(&primary.entries, &p)?;
    gpt::parse_entries(&backup.entries, &b)?;
    let table = (p.entry_count * ENTRY_BYTES) as usize;
    if primary.entries[..table] != backup.entries[..table] {
        return Err(GptError::BackupMismatch.into());
    }
    Ok(p)
}

/// The index of the one used entry named `name`.
fn find(table: &[u8], slots: usize, name: &str) -> Result<usize, MarkError> {
    let found: Vec<usize> = (0..slots).filter(|&s| used(entry(table, s)) && named(entry(table, s), name)).collect();
    match found[..] {
        [one] => Ok(one),
        _ => Err(MarkError::NoBootEntries),
    }
}

/// The slot's state from the table: `boot_<slot>`'s index and attributes, after checking `slot` is the active one.
pub fn slot_entry(primary: &Copy, header: &Header, slot: char) -> Result<(usize, u64), MarkError> {
    let other = match slot {
        'a' => 'b',
        'b' => 'a',
        _ => return Err(MarkError::NoSuchSlot),
    };
    let slots = header.entry_count as usize;
    let table = &primary.entries[..slots * ENTRY_BYTES as usize];
    let ours = find(table, slots, if slot == 'a' { "boot_a" } else { "boot_b" })?;
    let theirs = find(table, slots, if other == 'a' { "boot_a" } else { "boot_b" })?;
    let (mine, others) = (attributes(entry(table, ours)), attributes(entry(table, theirs)));
    if mine & ACTIVE == 0 || others & ACTIVE != 0 {
        return Err(MarkError::NotActive);
    }
    if mine & UNBOOTABLE != 0 {
        return Err(MarkError::Unbootable);
    }
    Ok((ours, mine))
}

pub fn plan(primary: &Copy, backup: &Copy, blocks: u64, block_bytes: u32, slot: char) -> Result<State, MarkError> {
    let header = check_table(primary, backup, blocks, block_bytes)?;
    let (index, before) = slot_entry(primary, &header, slot)?;
    if before & SUCCESSFUL != 0 {
        return Ok(State::Done(before));
    }
    let after = before | SUCCESSFUL;
    let slots = header.entry_count as usize;
    let mut entries = primary.entries.clone();
    entries[index * ENTRY_BYTES as usize + 48..][..8].copy_from_slice(&after.to_le_bytes());
    let crc = gpt::crc32(&entries[..slots * ENTRY_BYTES as usize]);
    let reseal = |copy: &Copy| {
        let mut header = copy.header.clone();
        header[88..92].copy_from_slice(&crc.to_le_bytes());
        let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        header[16..20].fill(0);
        let sum = gpt::crc32(&header[..size]);
        header[16..20].copy_from_slice(&sum.to_le_bytes());
        // Each copy keeps its own entry blocks; only the one entry's attributes change in both.
        let mut own = copy.entries.clone();
        own[index * ENTRY_BYTES as usize + 48..][..8].copy_from_slice(&after.to_le_bytes());
        Copy { header_at: copy.header_at, header, entries: own }
    };
    let mark = Mark { primary: reseal(primary), backup: reseal(backup), index, before, after };
    verify(primary, backup, &mark, blocks, block_bytes, slot)?;
    Ok(State::Ready(mark))
}

/// The change is what it claims: both new copies sound and agreeing, `boot_<slot>` now successful; in each copy every
/// entry byte but that one bit, and every header byte but the two CRCs, as before.
pub fn verify(primary: &Copy, backup: &Copy, mark: &Mark, blocks: u64, block_bytes: u32, slot: char) -> Result<(), MarkError> {
    let header = check_table(&mark.primary, &mark.backup, blocks, block_bytes)?;
    let bad = Err(MarkError::Table(GptError::BackupMismatch));
    let (index, now) = slot_entry(&mark.primary, &header, slot)?;
    if index != mark.index || now != mark.after || mark.after != mark.before | SUCCESSFUL || mark.before & SUCCESSFUL != 0 {
        return bad;
    }
    // The one byte holding bit 54, and the one bit in it.
    let at = mark.index * ENTRY_BYTES as usize + 48 + 6;
    for (before, after) in [(primary, &mark.primary), (backup, &mark.backup)] {
        if before.header_at != after.header_at || before.header.len() != after.header.len() {
            return bad;
        }
        if (0..before.header.len()).any(|i| before.header[i] != after.header[i] && !(16..20).contains(&i) && !(88..92).contains(&i)) {
            return bad;
        }
        if before.entries.len() != after.entries.len() {
            return bad;
        }
        for i in 0..before.entries.len() {
            let flipped = before.entries[i] ^ after.entries[i];
            if flipped != 0 && !(i == at && flipped == 0x40) {
                return bad;
            }
        }
    }
    Ok(())
}

/// The blocks to write, in order: the backup's entry block holding `boot_<slot>` and its header, then the primary's.
/// Until the primary header is written the old primary stays whole; a stop part way leaves a sound old primary or a
/// sound new backup, and ABL rewrites both copies from what it reads on its next decrement.
pub fn writes(mark: &Mark, block_bytes: u32, entries_at: (u64, u64)) -> Vec<(u64, &[u8])> {
    let block = mark.index * ENTRY_BYTES as usize / block_bytes as usize;
    let mut out = Vec::new();
    for (copy, at) in [(&mark.backup, entries_at.1), (&mark.primary, entries_at.0)] {
        out.push((at + block as u64, &copy.entries[block * block_bytes as usize..][..block_bytes as usize]));
        out.push((copy.header_at, &copy.header[..]));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gpt::image;

    pub const BLOCK: u32 = 4096;
    /// LUN 4 as the 6T's survey read it (results/phone-storage/survey-oneplus6t-2/console.log): 786432 blocks of
    /// 4 KiB, 96 entries from LBA 2, usable 6..=786426, the backup header in the last block.
    pub const BLOCKS: u64 = 786_432;
    pub const LAST_USABLE: u64 = 786_426;
    pub const ENTRIES: usize = 96;
    /// Where the backup's entries start: right before the backup header, three blocks for 96 entries.
    pub const BACKUP_ENTRIES: u64 = BLOCKS - 4;

    /// The survey's first-slot entries, boot_a with `boot_a` attributes and the rest as Android left them.
    pub fn parts(boot_a: u64, boot_b: u64) -> Vec<(&'static str, u64, u64, u64)> {
        let a = 0x107f_0000_0000_0000;
        let b = 0x107b_0000_0000_0000;
        alloc::vec![
            ("aop_a", 6, 133, a), ("tz_a", 134, 645, a), ("hyp_a", 646, 773, 0x007f << 48), ("modem_a", 774, 31493, a),
            ("bluetooth_a", 31494, 31749, a), ("mdtpsecapp_a", 31750, 32773, a), ("mdtp_a", 32774, 40965, a),
            ("abl_a", 40966, 43013, a), ("dsp_a", 43014, 51205, a), ("keymaster_a", 51206, 51333, a),
            ("boot_a", 51334, 67717, boot_a), ("cmnlib_a", 67718, 67845, a),
            ("aop_b", 340454, 340581, b), ("abl_b", 381414, 383461, b), ("boot_b", 391782, 408165, boot_b),
            ("vendor_b", 408470, 670613, b),
        ]
    }
    /// After `fastboot set_active a` and two boots from flash: priority 3, active, retry 5, not successful.
    pub const FRESH_A: u64 = 0x0000_0000_0000_0000 | 3 << 48 | ACTIVE | 5 << RETRY_SHIFT;
    /// Slot b as set_active a leaves it: priority 2, inactive, retry 7, successful from Android.
    pub const OTHER_B: u64 = 2 << 48 | 7 << RETRY_SHIFT | SUCCESSFUL;

    pub fn entries_block(parts: &[(&str, u64, u64, u64)]) -> Vec<u8> {
        let mut entries = image::entries_attributed(parts);
        entries.truncate(ENTRIES * ENTRY_BYTES as usize);
        entries
    }
    pub fn header_block(at: u64, alternate: u64, entries_at: u64, entries: &[u8]) -> Vec<u8> {
        let mut b = alloc::vec![0; BLOCK as usize];
        b[..92].copy_from_slice(&image::header(at, alternate, entries_at, LAST_USABLE, entries));
        b[80..84].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
        b[88..92].copy_from_slice(&gpt::crc32(entries).to_le_bytes());
        // Past the 92-byte header the block is not all zero on every medium: keep something there to see it kept.
        b[4000] = 0x5a;
        image::reseal(&mut b);
        b
    }
    pub fn table(boot_a: u64, boot_b: u64) -> (Copy, Copy) {
        let entries = entries_block(&parts(boot_a, boot_b));
        (
            Copy { header_at: 1, header: header_block(1, BLOCKS - 1, 2, &entries), entries: entries.clone() },
            Copy { header_at: BLOCKS - 1, header: header_block(BLOCKS - 1, 1, BACKUP_ENTRIES, &entries), entries },
        )
    }

    #[test]
    fn the_bits_are_qualcomms() {
        // PartitionTableUpdate.h: PART_ATT_ACTIVE_BIT 50, PART_ATT_MAX_RETRY_CNT_BIT 51, PART_ATT_SUCCESS_BIT 54,
        // PART_ATT_UNBOOTABLE_BIT 55; the HAL's AB_PARTITION_ATTR_BOOT_SUCCESSFUL is 1 << 6 of byte 48 + 6.
        assert_eq!((ACTIVE, SUCCESSFUL, UNBOOTABLE), (1 << 50, 1 << 54, 1 << 55));
        assert_eq!(SUCCESSFUL, (1u64 << 6) << (6 * 8));
        // The survey's boot_a from Android days: 0x0077 << 48 is priority 3, active, retry 6, successful.
        let android = 0x0077u64 << 48;
        assert_eq!((android & 3 << 48, android & ACTIVE != 0, retries(android), android & SUCCESSFUL != 0), (3 << 48, true, 6, true));
        assert_eq!(retries(FRESH_A), 5);
    }

    #[test]
    fn only_boot_a_successful_bit_and_the_crcs_change() {
        let (p, b) = table(FRESH_A, OTHER_B);
        let State::Ready(m) = plan(&p, &b, BLOCKS, BLOCK, 'a').unwrap() else { panic!() };
        assert_eq!((m.index, m.before, m.after), (10, FRESH_A, FRESH_A | SUCCESSFUL));
        for (before, after) in [(&p, &m.primary), (&b, &m.backup)] {
            let diff: Vec<usize> = (0..before.entries.len()).filter(|&i| before.entries[i] != after.entries[i]).collect();
            assert_eq!(diff, [10 * 128 + 54]);
            assert_eq!(after.entries[10 * 128 + 54], before.entries[10 * 128 + 54] | 0x40);
            let diff: Vec<usize> = (0..BLOCK as usize).filter(|&i| before.header[i] != after.header[i]).collect();
            assert!(diff.iter().all(|i| (16..20).contains(i) || (88..92).contains(i)), "{diff:?}");
            assert_eq!(after.header[4000], 0x5a);
        }
        // Both copies are sound with the new CRCs, and the GPT reads back the new attributes.
        let h = check_table(&m.primary, &m.backup, BLOCKS, BLOCK).unwrap();
        assert_eq!(h.entries_crc, gpt::crc32(&m.primary.entries[..ENTRIES * 128]));
        assert_eq!(slot_entry(&m.primary, &h, 'a'), Ok((10, FRESH_A | SUCCESSFUL)));
        // Then marking again writes nothing.
        assert_eq!(plan(&m.primary, &m.backup, BLOCKS, BLOCK, 'a'), Ok(State::Done(FRESH_A | SUCCESSFUL)));
    }

    #[test]
    fn slot_b_is_marked_in_its_own_entry() {
        let a = 2 << 48 | 7 << RETRY_SHIFT | SUCCESSFUL;
        let fresh_b = 3 << 48 | ACTIVE | 6 << RETRY_SHIFT;
        let (p, b) = table(a, fresh_b);
        let State::Ready(m) = plan(&p, &b, BLOCKS, BLOCK, 'b').unwrap() else { panic!() };
        assert_eq!((m.index, m.after), (14, fresh_b | SUCCESSFUL));
        assert_eq!(plan(&p, &b, BLOCKS, BLOCK, 'a'), Err(MarkError::NotActive));
    }

    #[test]
    fn the_backup_goes_first_and_only_the_two_blocks_of_each_copy() {
        let (p, b) = table(FRESH_A, OTHER_B);
        let State::Ready(m) = plan(&p, &b, BLOCKS, BLOCK, 'a').unwrap() else { panic!() };
        let w = writes(&m, BLOCK, (2, BACKUP_ENTRIES));
        let lbas: Vec<u64> = w.iter().map(|(lba, _)| *lba).collect();
        assert_eq!(lbas, [BACKUP_ENTRIES, BLOCKS - 1, 2, 1]);
        assert!(w.iter().all(|(_, bytes)| bytes.len() == BLOCK as usize));
        // boot_a moved to slot 40, in the second entry block: that block is written.
        let mut entries = p.entries.clone();
        let boot_a = entries[10 * 128..][..128].to_vec();
        entries[10 * 128..][..128].fill(0);
        entries[40 * 128..][..128].copy_from_slice(&boot_a);
        let p = Copy { header_at: 1, header: header_block(1, BLOCKS - 1, 2, &entries), entries: entries.clone() };
        let b = Copy { header_at: BLOCKS - 1, header: header_block(BLOCKS - 1, 1, BACKUP_ENTRIES, &entries), entries };
        let State::Ready(m) = plan(&p, &b, BLOCKS, BLOCK, 'a').unwrap() else { panic!() };
        assert_eq!(m.index, 40);
        let lbas: Vec<u64> = writes(&m, BLOCK, (2, BACKUP_ENTRIES)).iter().map(|(lba, _)| *lba).collect();
        assert_eq!(lbas, [BACKUP_ENTRIES + 1, BLOCKS - 1, 3, 1]);
    }

    #[test]
    fn anything_but_the_expected_table_is_refused() {
        let (p, b) = table(FRESH_A, OTHER_B);
        let refused = |p: &Copy, b: &Copy, slot| plan(p, b, BLOCKS, BLOCK, slot).unwrap_err();
        // The wrong slot, or no slot.
        assert_eq!(refused(&p, &b, 'b'), MarkError::NotActive);
        assert_eq!(refused(&p, &b, 'c'), MarkError::NoSuchSlot);
        // Both active, neither active, or ours unbootable.
        let (p2, b2) = table(FRESH_A, OTHER_B | ACTIVE);
        assert_eq!(refused(&p2, &b2, 'a'), MarkError::NotActive);
        let (p2, b2) = table(FRESH_A & !ACTIVE, OTHER_B);
        assert_eq!(refused(&p2, &b2, 'a'), MarkError::NotActive);
        let (p2, b2) = table(FRESH_A | UNBOOTABLE, OTHER_B);
        assert_eq!(refused(&p2, &b2, 'a'), MarkError::Unbootable);
        // A unit of another size.
        assert_eq!(plan(&p, &b, BLOCKS + 1, BLOCK, 'a'), Err(MarkError::Table(GptError::Location)));
        // A broken copy, or copies that disagree.
        let mut bad = b.clone();
        bad.entries[200] ^= 1;
        assert_eq!(refused(&p, &bad, 'a'), MarkError::Table(GptError::EntriesCrc));
        let mut bad = p.clone();
        bad.header[60] ^= 1;
        assert_eq!(refused(&bad, &b, 'a'), MarkError::Table(GptError::HeaderCrc));
        let (other, _) = table(FRESH_A | 1 << 60, OTHER_B);
        assert_eq!(refused(&other, &b, 'a'), MarkError::Table(GptError::BackupMismatch));
        // No boot_b, or two boot_a.
        let mut no_b = parts(FRESH_A, OTHER_B);
        no_b.retain(|p| p.0 != "boot_b");
        let entries = entries_block(&no_b);
        let p3 = Copy { header_at: 1, header: header_block(1, BLOCKS - 1, 2, &entries), entries: entries.clone() };
        let b3 = Copy { header_at: BLOCKS - 1, header: header_block(BLOCKS - 1, 1, BACKUP_ENTRIES, &entries), entries };
        assert_eq!(refused(&p3, &b3, 'a'), MarkError::NoBootEntries);
        let mut two = parts(FRESH_A, OTHER_B);
        two.push(("boot_a", 670614, 670629, FRESH_A));
        let entries = entries_block(&two);
        let p4 = Copy { header_at: 1, header: header_block(1, BLOCKS - 1, 2, &entries), entries: entries.clone() };
        let b4 = Copy { header_at: BLOCKS - 1, header: header_block(BLOCKS - 1, 1, BACKUP_ENTRIES, &entries), entries };
        assert_eq!(refused(&p4, &b4, 'a'), MarkError::NoBootEntries);
        // An entry array of the wrong length.
        let mut short = p.clone();
        short.entries.truncate(BLOCK as usize);
        assert_eq!(refused(&short, &b, 'a'), MarkError::Geometry);
    }

    #[test]
    fn verify_catches_any_other_byte_changed() {
        let (p, b) = table(FRESH_A, OTHER_B);
        let State::Ready(m) = plan(&p, &b, BLOCKS, BLOCK, 'a').unwrap() else { panic!() };
        // One more bit at a time, in both copies with both headers resealed, so that the tables stay sound and
        // only the comparison with the old table can tell: another entry's attributes, boot_a's retry count or
        // priority, its name or extent, boot_b, an unused slot, padding past the table.
        for (at, bit) in [(3 * 128 + 54, 0x40), (10 * 128 + 54, 0x08), (10 * 128 + 54, 0x01), (10 * 128 + 55, 0x10),
            (10 * 128 + 60, 1), (10 * 128 + 40, 1), (14 * 128 + 54, 0x40), (90 * 128, 1)]
        {
            let mut e = m.clone();
            for c in [&mut e.primary, &mut e.backup] {
                c.entries[at] ^= bit;
                let crc = gpt::crc32(&c.entries[..ENTRIES * 128]);
                c.header[88..92].copy_from_slice(&crc.to_le_bytes());
                image::reseal(&mut c.header);
            }
            assert!(verify(&p, &b, &e, BLOCKS, BLOCK, 'a').is_err(), "byte {at} bit {bit:#x}");
        }
        let mut e = m.clone();
        e.primary.header[60] ^= 1;
        image::reseal(&mut e.primary.header);
        assert!(verify(&p, &b, &e, BLOCKS, BLOCK, 'a').is_err());
        let mut e = m.clone();
        e.backup.header[4000] ^= 1;
        assert!(verify(&p, &b, &e, BLOCKS, BLOCK, 'a').is_err());
        assert_eq!(verify(&p, &b, &m, BLOCKS, BLOCK, 'a'), Ok(()));
    }
}
