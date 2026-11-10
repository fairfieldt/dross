//! SCSI REQUEST SENSE: an empty removable-media reader is not a spinning-up disk.
// Fixed/descriptor field positions also appear in Linux scsi_normalize_sense (drivers/scsi/scsi_common.c).
pub(crate) fn no_medium(sense: &[u8]) -> bool {
    match sense.first().map(|byte| byte & 0x7f) {
        Some(0x70 | 0x71) if sense.len() >= 14 && sense[7] >= 6 => sense[2] & 15 == 2 && sense[12] == 0x3a,
        Some(0x72 | 0x73) if sense.len() >= 4 => sense[1] & 15 == 2 && sense[2] == 0x3a,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_readers_are_distinct_from_spinup_attention_and_truncated_sense() {
        let mut fixed = [0; 18];
        fixed[0] = 0x70; fixed[2] = 2; fixed[7] = 10; fixed[12] = 0x3a;
        assert!(no_medium(&fixed));
        assert!(no_medium(&[0x72, 2, 0x3a, 0]));
        fixed[12] = 4;
        assert!(!no_medium(&fixed));
        fixed[12] = 0x3a; fixed[2] = 6;
        assert!(!no_medium(&fixed));
        fixed[2] = 2;
        assert!(!no_medium(&fixed[..13]));
        assert!(!no_medium(&[0x72, 2, 0x3a]));
        fixed[7] = 0;
        assert!(!no_medium(&fixed));
    }
}
