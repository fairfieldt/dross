//! Literal native transport restriction for the separate cold observer only.
pub(crate) fn write_allowed(bdf: u32, offset: u64, width: u64, value: u64, attempts: u8) -> bool {
    bdf == 0x0401 && offset == 4 && width == 2 && matches!(value, 0x0400 | 0x0402) && attempts < 2
}
pub(crate) fn reply_ok(bytes: &[u8]) -> bool {
    // CONFIG_WRITE has no output payload/value/handles; only the exact zero ACK.
    bytes.len() == 16 && bytes.iter().all(|&v| v == 0)
}
#[cfg(test)]
mod tests {
    extern crate alloc;
    #[test]
    fn only_exact_two_command_words_and_max_two_attempts() {
        assert!(super::write_allowed(0x401, 4, 2, 0x400, 0));
        assert!(super::write_allowed(0x401, 4, 2, 0x402, 1));
        for (bdf, at, width, value, count) in [
            (0x400, 4, 2, 0x400, 0),
            (0x401, 6, 2, 0x400, 0),
            (0x401, 4, 4, 0x400, 0),
            (0x401, 4, 1, 0x400, 0),
            (0x401, 4, 2, 6, 0),
            (0x401, 4, 2, 0, 0),
            (0x401, 4, 2, 0x404, 0),
            (0x401, 4, 2, 0x402, 2),
        ] {
            assert!(!super::write_allowed(bdf, at, width, value, count));
        }
    }
    #[test]
    fn malformed_error_or_nonzero_value_is_not_a_write_ack() {
        assert!(super::reply_ok(&[0; 16]));
        for n in [0, 8, 15, 17, 32] {
            assert!(!super::reply_ok(&alloc::vec![0;n]));
        }
        for at in 0..16 {
            let mut bytes = [0; 16];
            bytes[at] = 1;
            assert!(!super::reply_ok(&bytes));
        }
    }
}
