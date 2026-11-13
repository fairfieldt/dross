//! Dross's own partition, carved from the end of `userdata` on LUN 0: the one change this crate makes to a GPT.
//!
//! The edit shortens the `userdata` entry by `take` blocks at its end and puts a `dross` entry over exactly the
//! freed blocks in the first unused entry slot. Nothing else changes: every other entry, both headers' fields (their
//! own and alternate LBAs, usable range, disk GUID, entry array location and size) and the bytes of the header blocks
//! past the header stay as read. Only each header's entries CRC and header CRC are recomputed. The backup stays where
//! it is, since the logical unit's size does not change.
//!
//! It is pure: callers read both copies, ask `plan` for the new blocks, write them in `writes` order and read them
//! back. `plan` refuses unless the table is exactly what the caller expected (`Plan::userdata`) or already edited.
use crate::gpt::{self, ENTRY_BYTES, GptError, Header};
use alloc::vec::Vec;

/// Dross's partition type, chosen for this (no other system uses it, so Android, ABL and Linux leave it alone).
pub const DROSS_TYPE: [u8; 16] = match guid("4bf2d2b4-c6be-49c9-b187-59f5782decfa") {
    Some(g) => g,
    None => panic!(),
};
pub const NAME: &str = "dross";
const SHRUNK: &str = "userdata";
/// userdata must keep at least this much (8 GiB of 4 KiB blocks): Android needs room to set itself up again.
pub const KEEP_MIN_BLOCKS: u64 = 2 * 1024 * 1024;

/// A GUID's text form as GPT stores it: the first three groups little-endian, the rest as written.
pub const fn guid(text: &str) -> Option<[u8; 16]> {
    let t = text.as_bytes();
    if t.len() != 36 || t[8] != b'-' || t[13] != b'-' || t[18] != b'-' || t[23] != b'-' {
        return None;
    }
    // Byte i of the stored GUID comes from the text digits at ORDER[i].
    const ORDER: [usize; 16] = [6, 4, 2, 0, 11, 9, 16, 14, 19, 21, 24, 26, 28, 30, 32, 34];
    let mut out = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        let (Some(hi), Some(lo)) = (hex(t[ORDER[i]]), hex(t[ORDER[i] + 1])) else { return None };
        out[i] = hi << 4 | lo;
        i += 1;
    }
    Some(out)
}
const fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// What the caller expects and wants. `userdata` is its extent now, inclusive, as a survey read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub lun_blocks: u64,
    pub block_bytes: u32,
    pub userdata: (u64, u64),
    pub take: u64,
    /// The new entry's unique GUID, as stored.
    pub unique: [u8; 16],
}
impl Plan {
    pub fn dross(&self) -> (u64, u64) {
        (self.userdata.1 + 1 - self.take, self.userdata.1)
    }
    pub fn userdata_after(&self) -> (u64, u64) {
        (self.userdata.0, self.userdata.1 - self.take)
    }
}

/// One copy of the table as it is on the medium: its header block and its entry array blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub header_at: u64,
    pub header: Vec<u8>,
    pub entries: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    Table(GptError),
    /// The logical unit or block size is not the plan's.
    Geometry,
    /// No entry, or more than one, is named userdata.
    NoUserdata,
    /// userdata's extent is not the one the plan was made from.
    NotAsExpected,
    /// userdata does not end the usable range, so its end is not free to give away.
    NotLast,
    /// userdata would keep less than KEEP_MIN_BLOCKS, or the plan takes nothing.
    TooSmall,
    NoFreeEntry,
    /// A dross entry exists, but not the one this plan makes.
    NameTaken,
    /// The plan's unique GUID is zero or already some entry's.
    UniqueInUse,
}
impl From<GptError> for EditError {
    fn from(e: GptError) -> Self {
        Self::Table(e)
    }
}

/// The table after the edit, both copies, and where the two changed entries are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub primary: Copy,
    pub backup: Copy,
    pub userdata_slot: usize,
    pub dross_slot: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// The table is as the plan expects; this is it after the edit.
    Ready(Edit),
    /// The table already is the plan's result: nothing to write.
    Done,
}

fn entry(entries: &[u8], slot: usize) -> &[u8] {
    &entries[slot * ENTRY_BYTES as usize..][..ENTRY_BYTES as usize]
}
fn extent(e: &[u8]) -> (u64, u64) {
    (u64::from_le_bytes(e[32..40].try_into().unwrap()), u64::from_le_bytes(e[40..48].try_into().unwrap()))
}
fn named(e: &[u8], name: &str) -> bool {
    let mut units = name.encode_utf16().chain(core::iter::repeat(0));
    e[56..128].chunks_exact(2).all(|u| u16::from_le_bytes([u[0], u[1]]) == units.next().unwrap())
}
fn used(e: &[u8]) -> bool {
    e[..16].iter().any(|&b| b != 0)
}

/// Both copies read and checked as the probe checks them: headers at 1 and the last block, sound, agreeing, with
/// identical entry arrays. Returns the primary's header.
pub fn check_table(primary: &Copy, backup: &Copy, blocks: u64, block_bytes: u32) -> Result<Header, EditError> {
    let p = gpt::parse_header(&primary.header, primary.header_at, blocks, block_bytes)?;
    let b = gpt::parse_header(&backup.header, backup.header_at, blocks, block_bytes)?;
    if primary.header_at != 1 || backup.header_at != blocks - 1 {
        return Err(GptError::Location.into());
    }
    gpt::check_copies(&p, &b, blocks)?;
    gpt::parse_entries(&primary.entries, &p)?;
    gpt::parse_entries(&backup.entries, &b)?;
    let table = (p.entry_count * ENTRY_BYTES) as usize;
    if primary.entries[..table] != backup.entries[..table] {
        return Err(GptError::BackupMismatch.into());
    }
    Ok(p)
}

pub fn plan(primary: &Copy, backup: &Copy, plan: &Plan) -> Result<State, EditError> {
    if plan.block_bytes == 0 || plan.lun_blocks < 2 {
        return Err(EditError::Geometry);
    }
    let header = check_table(primary, backup, plan.lun_blocks, plan.block_bytes)?;
    let slots = header.entry_count as usize;
    let table = &primary.entries[..slots * ENTRY_BYTES as usize];
    let find = |name: &str| (0..slots).filter(|&s| used(entry(table, s)) && named(entry(table, s), name)).collect::<Vec<_>>();
    let userdata = find(SHRUNK);
    let [userdata] = userdata[..] else { return Err(EditError::NoUserdata) };
    let dross = find(NAME);
    if let [d] = dross[..] {
        let e = entry(table, d);
        let done = extent(e) == plan.dross()
            && e[..16] == DROSS_TYPE
            && e[16..32] == plan.unique
            && e[48..56] == [0; 8]
            && extent(entry(table, userdata)) == plan.userdata_after();
        return if done { Ok(State::Done) } else { Err(EditError::NameTaken) };
    } else if !dross.is_empty() {
        return Err(EditError::NameTaken);
    }
    if extent(entry(table, userdata)) != plan.userdata {
        return Err(EditError::NotAsExpected);
    }
    if plan.userdata.1 != header.last_usable {
        return Err(EditError::NotLast);
    }
    let size = plan.userdata.1 - plan.userdata.0 + 1;
    if plan.take == 0 || plan.take >= size || size - plan.take < KEEP_MIN_BLOCKS {
        return Err(EditError::TooSmall);
    }
    if plan.unique == [0; 16] || (0..slots).any(|s| used(entry(table, s)) && entry(table, s)[16..32] == plan.unique) {
        return Err(EditError::UniqueInUse);
    }
    let free = (0..slots).find(|&s| entry(table, s).iter().all(|&b| b == 0)).ok_or(EditError::NoFreeEntry)?;

    let mut entries = primary.entries.clone();
    let shrunk = &mut entries[userdata * ENTRY_BYTES as usize..][..ENTRY_BYTES as usize];
    shrunk[40..48].copy_from_slice(&plan.userdata_after().1.to_le_bytes());
    let new = &mut entries[free * ENTRY_BYTES as usize..][..ENTRY_BYTES as usize];
    let (first, last) = plan.dross();
    new[..16].copy_from_slice(&DROSS_TYPE);
    new[16..32].copy_from_slice(&plan.unique);
    new[32..40].copy_from_slice(&first.to_le_bytes());
    new[40..48].copy_from_slice(&last.to_le_bytes());
    for (at, unit) in NAME.encode_utf16().enumerate() {
        new[56 + at * 2..][..2].copy_from_slice(&unit.to_le_bytes());
    }
    let crc = gpt::crc32(&entries[..slots * ENTRY_BYTES as usize]);
    let reseal = |copy: &Copy| {
        let mut header = copy.header.clone();
        header[88..92].copy_from_slice(&crc.to_le_bytes());
        let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        header[16..20].fill(0);
        let sum = gpt::crc32(&header[..size]);
        header[16..20].copy_from_slice(&sum.to_le_bytes());
        // The backup's entry array holds the same bytes, block padding included.
        Copy { header_at: copy.header_at, header, entries: entries.clone() }
    };
    let edit = Edit { primary: reseal(primary), backup: reseal(backup), userdata_slot: userdata, dross_slot: free };
    verify(primary, backup, &edit, plan)?;
    Ok(State::Ready(edit))
}

/// The edit is what it claims: both new copies sound and agreeing; the two changed entries hold exactly the plan;
/// every other entry, every other header byte and every byte past the table are as before.
pub fn verify(primary: &Copy, backup: &Copy, edit: &Edit, plan: &Plan) -> Result<(), EditError> {
    let header = check_table(&edit.primary, &edit.backup, plan.lun_blocks, plan.block_bytes)?;
    let slots = header.entry_count as usize;
    let bad = Err(EditError::Table(GptError::BackupMismatch));
    for (before, after) in [(primary, &edit.primary), (backup, &edit.backup)] {
        if before.header_at != after.header_at || before.header.len() != after.header.len() {
            return bad;
        }
        let differs = (0..before.header.len()).filter(|&i| before.header[i] != after.header[i]);
        if differs.clone().any(|i| !(16..20).contains(&i) && !(88..92).contains(&i)) {
            return bad;
        }
        let table = slots * ENTRY_BYTES as usize;
        if before.entries.len() != after.entries.len() || before.entries[table..] != after.entries[table..] {
            return bad;
        }
        for s in 0..slots {
            if s != edit.userdata_slot && s != edit.dross_slot && entry(&before.entries, s) != entry(&after.entries, s) {
                return bad;
            }
        }
        let (u0, u1) = (entry(&before.entries, edit.userdata_slot), entry(&after.entries, edit.userdata_slot));
        if u0[..40] != u1[..40] || u0[48..] != u1[48..] || extent(u1) != plan.userdata_after() {
            return bad;
        }
        let d = entry(&after.entries, edit.dross_slot);
        if entry(&before.entries, edit.dross_slot).iter().any(|&b| b != 0)
            || d[..16] != DROSS_TYPE
            || d[16..32] != plan.unique
            || extent(d) != plan.dross()
            || d[48..56] != [0; 8]
            || !named(d, NAME)
        {
            return bad;
        }
    }
    Ok(())
}

/// The blocks to write, in order: the backup's entries and header, then the primary's. Until the primary header is
/// written the old primary stays whole; a stop after the backup leaves a sound old primary beside a sound new backup,
/// and one in the primary's entries leaves a sound new backup.
pub fn writes(edit: &Edit, block_bytes: u32, entries_at: (u64, u64)) -> Vec<(u64, &[u8])> {
    let mut out = Vec::new();
    for (copy, at) in [(&edit.backup, entries_at.1), (&edit.primary, entries_at.0)] {
        for (i, block) in copy.entries.chunks_exact(block_bytes as usize).enumerate() {
            out.push((at + i as u64, block));
        }
        out.push((copy.header_at, &copy.header[..]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpt::image;

    const BLOCK: u32 = 4096;
    const BLOCKS: u64 = 3_000_000;
    const UNIQUE: [u8; 16] = [7; 16];

    /// A phone-shaped LUN 0: userdata to the end of the usable range, 32 entry slots (one block), as the survey saw.
    fn table() -> (Copy, Copy, u64) {
        let last_usable = BLOCKS - 6;
        let parts = [
            ("ssd", 6, 7, 0),
            ("persist", 8, 8199, 0),
            ("system_a", 8200, 9199, 0x007f_0000_0000_0000),
            ("userdata", 9200, last_usable, 0),
        ];
        let mut entries = image::entries_attributed(&parts);
        entries.truncate(32 * ENTRY_BYTES as usize);
        let primary = image::header(1, BLOCKS - 1, 2, last_usable, &entries);
        let backup = image::header(BLOCKS - 1, 1, BLOCKS - 2, last_usable, &entries);
        let block = |h: &[u8; 92]| {
            let mut b = alloc::vec![0; BLOCK as usize];
            b[..92].copy_from_slice(h);
            b
        };
        // 32 entries per header, not image's 128: fix the count and reseal.
        let fix = |mut b: Vec<u8>| {
            b[80..84].copy_from_slice(&32u32.to_le_bytes());
            b[88..92].copy_from_slice(&gpt::crc32(&entries).to_le_bytes());
            image::reseal(&mut b);
            b
        };
        (
            Copy { header_at: 1, header: fix(block(&primary)), entries: entries.clone() },
            Copy { header_at: BLOCKS - 1, header: fix(block(&backup)), entries },
            last_usable,
        )
    }
    fn the_plan(last: u64) -> Plan {
        Plan { lun_blocks: BLOCKS, block_bytes: BLOCK, userdata: (9200, last), take: 8_388_608 / 16, unique: UNIQUE }
    }

    #[test]
    fn the_guid_text_form_is_stored_mixed_endian() {
        assert_eq!(
            guid("4bf2d2b4-c6be-49c9-b187-59f5782decfa").unwrap(),
            [0xb4, 0xd2, 0xf2, 0x4b, 0xbe, 0xc6, 0xc9, 0x49, 0xb1, 0x87, 0x59, 0xf5, 0x78, 0x2d, 0xec, 0xfa]
        );
        assert_eq!(guid("4bf2d2b4-c6be-49c9-b187-59f5782decf"), None);
        assert_eq!(guid("4bf2d2b4xc6be-49c9-b187-59f5782decfa"), None);
        assert_eq!(guid("4bf2d2b4-c6be-49c9-b187-59f5782decfg"), None);
    }

    #[test]
    fn the_edit_moves_userdata_end_and_adds_dross_over_exactly_the_freed_blocks() {
        let (p, b, last) = table();
        let plan = the_plan(last);
        let State::Ready(edit) = super::plan(&p, &b, &plan).unwrap() else { panic!() };
        assert_eq!((edit.userdata_slot, edit.dross_slot), (3, 4));
        let header = check_table(&edit.primary, &edit.backup, BLOCKS, BLOCK).unwrap();
        let parts = gpt::parse_entries(&edit.primary.entries, &header).unwrap();
        let (d0, d1) = plan.dross();
        assert_eq!(d1 - d0 + 1, plan.take);
        assert_eq!(parts[3], gpt::Partition { name: "userdata".into(), first: 9200, last: d0 - 1 });
        assert_eq!(parts[4], gpt::Partition { name: "dross".into(), first: d0, last });
        assert_eq!(gpt::free_extents(&header, &parts), []);
        // Every other entry, and the rest of both headers, byte for byte.
        for s in [0, 1, 2].into_iter().chain(5..32) {
            assert_eq!(entry(&p.entries, s), entry(&edit.primary.entries, s));
            assert_eq!(entry(&b.entries, s), entry(&edit.backup.entries, s));
        }
        for (before, after) in [(&p, &edit.primary), (&b, &edit.backup)] {
            for i in (0..BLOCK as usize).filter(|i| !(16..20).contains(i) && !(88..92).contains(i)) {
                assert_eq!(before.header[i], after.header[i], "byte {i}");
            }
        }
        // Then the table is the plan's result, and editing it again writes nothing.
        assert_eq!(super::plan(&edit.primary, &edit.backup, &plan), Ok(State::Done));
    }

    #[test]
    fn the_backup_goes_first_and_every_block_written_is_a_table_block() {
        let (p, b, last) = table();
        let State::Ready(edit) = plan(&p, &b, &the_plan(last)).unwrap() else { panic!() };
        let w = writes(&edit, BLOCK, (2, BLOCKS - 2));
        let lbas: Vec<u64> = w.iter().map(|(lba, _)| *lba).collect();
        assert_eq!(lbas, [BLOCKS - 2, BLOCKS - 1, 2, 1]);
        assert!(w.iter().all(|(_, bytes)| bytes.len() == BLOCK as usize));
        // Stopped after the backup, or after the primary's entries: each copy on its own is still a sound table,
        // the old primary until its header is written and the new backup from the start.
        let sound = |c: &Copy| {
            let h = gpt::parse_header(&c.header, c.header_at, BLOCKS, BLOCK).unwrap();
            gpt::parse_entries(&c.entries, &h).is_ok()
        };
        assert!(sound(&p) && sound(&edit.backup));
        let torn = Copy { entries: edit.primary.entries.clone(), ..p.clone() };
        assert!(!sound(&torn) && sound(&edit.backup));
    }

    #[test]
    fn anything_but_the_expected_table_is_refused() {
        let (p, b, last) = table();
        let plan = the_plan(last);
        let refused = |p: &Copy, b: &Copy, plan: &Plan| super::plan(p, b, plan).unwrap_err();
        assert_eq!(refused(&p, &b, &Plan { userdata: (9200, last - 1), ..plan }), EditError::NotAsExpected);
        assert_eq!(refused(&p, &b, &Plan { userdata: (9201, last), ..plan }), EditError::NotAsExpected);
        assert_eq!(refused(&p, &b, &Plan { lun_blocks: BLOCKS + 1, ..plan }), EditError::Table(GptError::Location));
        assert_eq!(refused(&p, &b, &Plan { take: 0, ..plan }), EditError::TooSmall);
        let all_but = last - 9200 + 1 - KEEP_MIN_BLOCKS + 1;
        assert_eq!(refused(&p, &b, &Plan { take: all_but, ..plan }), EditError::TooSmall);
        assert!(super::plan(&p, &b, &Plan { take: all_but - 1, ..plan }).is_ok());
        assert_eq!(refused(&p, &b, &Plan { unique: [0; 16], ..plan }), EditError::UniqueInUse);
        let mut taken = UNIQUE;
        taken[..16].copy_from_slice(&entry(&p.entries, 1)[16..32]);
        assert_eq!(refused(&p, &b, &Plan { unique: taken, ..plan }), EditError::UniqueInUse);
        // A broken copy, or copies that disagree.
        let mut bad = b.clone();
        bad.entries[200] ^= 1;
        assert_eq!(refused(&p, &bad, &plan), EditError::Table(GptError::EntriesCrc));
        let mut bad = p.clone();
        bad.header[60] ^= 1;
        assert_eq!(refused(&bad, &b, &plan), EditError::Table(GptError::HeaderCrc));
    }

    #[test]
    fn a_table_with_userdata_not_last_no_free_slot_or_another_dross_is_refused() {
        let (p, b, last) = table();
        let plan = the_plan(last);
        // Rebuild with a partition after userdata.
        let rebuild = |parts: &[(&str, u64, u64, u64)], slots: usize| {
            let mut entries = image::entries_attributed(parts);
            entries.truncate(slots * ENTRY_BYTES as usize);
            let crc = gpt::crc32(&entries);
            let mut copies = [p.clone(), b.clone()];
            for c in copies.iter_mut() {
                c.header[80..84].copy_from_slice(&(slots as u32).to_le_bytes());
                c.header[88..92].copy_from_slice(&crc.to_le_bytes());
                image::reseal(&mut c.header);
                c.entries = entries.clone();
                c.entries.resize(BLOCK as usize, 0);
            }
            let [p, b] = copies;
            (p, b)
        };
        let base = [("ssd", 6, 7, 0), ("persist", 8, 8199, 0), ("system_a", 8200, 9199, 0)];
        let (p2, b2) = rebuild(&[base[0], base[1], base[2], ("userdata", 9200, last - 10, 0), ("frp", last - 9, last, 0)], 32);
        assert_eq!(super::plan(&p2, &b2, &Plan { userdata: (9200, last - 10), ..plan }), Err(EditError::NotLast));
        let (p3, b3) = rebuild(&[base[0], base[1], base[2], ("userdata", 9200, last, 0)], 4);
        assert_eq!(super::plan(&p3, &b3, &plan), Err(EditError::NoFreeEntry));
        let (p4, b4) = rebuild(&[base[0], base[1], ("dross", 8200, 9199, 0), ("userdata", 9200, last, 0)], 32);
        assert_eq!(super::plan(&p4, &b4, &plan), Err(EditError::NameTaken));
        let (p5, b5) = rebuild(&[base[0], base[1], base[2]], 32);
        assert_eq!(super::plan(&p5, &b5, &plan), Err(EditError::NoUserdata));
    }

    #[test]
    fn verify_catches_any_other_byte_changed() {
        let (p, b, last) = table();
        let plan = the_plan(last);
        let State::Ready(edit) = super::plan(&p, &b, &plan).unwrap() else { panic!() };
        // Flip one byte at a time, in both copies with both headers resealed, so that the tables stay sound and only
        // the comparison with the old table can tell: another entry, userdata's start, type or name, dross's attributes
        // or name, an unused slot.
        for at in [0usize, 128 + 40, 2 * 128 + 50, 3 * 128 + 32, 3 * 128 + 5, 3 * 128 + 60, 4 * 128 + 48, 4 * 128 + 70, 31 * 128] {
            let mut e = edit.clone();
            for c in [&mut e.primary, &mut e.backup] {
                c.entries[at] ^= 0x10;
                let crc = gpt::crc32(&c.entries[..32 * ENTRY_BYTES as usize]);
                c.header[88..92].copy_from_slice(&crc.to_le_bytes());
                image::reseal(&mut c.header);
            }
            assert!(verify(&p, &b, &e, &plan).is_err(), "byte {at}");
        }
        let mut e = edit.clone();
        e.primary.header[60] ^= 1;
        image::reseal(&mut e.primary.header);
        assert!(verify(&p, &b, &e, &plan).is_err());
        assert_eq!(verify(&p, &b, &edit, &plan), Ok(()));
    }
}
