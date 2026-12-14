//! Selecting unused sectors after every MBR partition for one transient IDE-DMA capture.
use filedisk::Partition;

/// Keep the first sectors after the partition map untouched.
pub const GUARD_SECTORS: u64 = 16;

/// The first of `needed` sectors in the unpartitioned tail, after a guard. Every partition type is included; the MBR
/// parser has already checked that each range is inside the disk and primary ranges do not overlap.
pub fn tail(partitions: &[Partition], disk_sectors: u64, needed: u64) -> Result<u64, &'static str> {
    if needed == 0 {
        return Err("the scratch range is empty");
    }
    let used_end = partitions
        .iter()
        .map(|partition| partition.first.checked_add(partition.sectors))
        .collect::<Option<alloc::vec::Vec<_>>>()
        .and_then(|ends| ends.into_iter().max())
        .ok_or("the disk has no partition")?;
    let first = used_end.checked_add(GUARD_SECTORS).ok_or("the partition end overflows")?;
    if first.checked_add(needed).is_none_or(|end| end > disk_sectors) {
        return Err("the unpartitioned disk tail is too short");
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partition(first: u64, sectors: u64) -> Partition {
        Partition { number: 1, kind: 7, first, sectors }
    }

    #[test]
    fn vaio_tail_matches_the_measured_partition_map() {
        // The exclusive end of the last logical partition is 0x950e4c1. Sixteen untouched sectors follow it.
        let extended_end = 0x950_e4c1;
        assert_eq!(tail(&[partition(63, 10_000), partition(0x1000, extended_end - 0x1000)], 0x950_f8b0, 255), Ok(0x950_e4d1));
    }

    #[test]
    fn no_partition_or_not_enough_tail_is_refused() {
        assert_eq!(tail(&[], 1000, 1), Err("the disk has no partition"));
        assert_eq!(tail(&[partition(1, 900)], 1000, 85), Err("the unpartitioned disk tail is too short"));
        assert_eq!(tail(&[partition(1, 900)], 1000, 83), Ok(917));
        assert_eq!(tail(&[partition(1, 900)], 1000, 0), Err("the scratch range is empty"));
    }
}
