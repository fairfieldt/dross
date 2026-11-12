//! Exact ACPI payload length and page-aligned Memory backing are distinct.
pub fn layout(length: u64) -> Option<(u64, u64)> {
    if !(36..=16 * 1024 * 1024).contains(&length) {
        return None;
    }
    Some((length, length.next_multiple_of(4096)))
}
#[cfg(test)]
mod tests {
    #[test]
    fn indite_vfct_uses_valid_memory_allocation_without_extending_payload() {
        let (exact, backing) = super::layout(131_232).unwrap();
        assert_eq!(exact, 131_232);
        assert_eq!(backing, 135_168);
        // Memory::allocate_in rejects non-page-aligned allocations.
        assert_eq!(backing % 4096, 0);
        assert!(exact < backing && backing - exact < 4096);
    }
    #[test]
    fn table_bounds_and_already_aligned_payloads() {
        assert!(super::layout(35).is_none());
        assert!(super::layout(16 * 1024 * 1024 + 1).is_none());
        assert_eq!(super::layout(4096), Some((4096, 4096)));
    }
}
