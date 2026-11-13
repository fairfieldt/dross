//! Range planning for the privileged non-coherent DMA synchronization ABI.
use core::ops::Range;
pub const ALIGN: usize = 128;

pub fn range(offset: usize, length: usize, allocation: usize, invalidate: bool) -> Option<Range<usize>> {
    let end = offset.checked_add(length).filter(|&end| end <= allocation)?;
    // Callers already isolate device-owned bytes in at least 64-byte units.
    // The SDM845 single-slot layout separately isolates each of those units
    // from any independently live structure at the ABI's 128-byte boundary.
    if invalidate && (!offset.is_multiple_of(dma_memory::CACHE_LINE)
        || !length.is_multiple_of(dma_memory::CACHE_LINE)) { return None; }
    if length == 0 { return Some(offset..offset); }
    let begin = offset / ALIGN * ALIGN;
    let end = end.checked_next_multiple_of(ALIGN).filter(|&end| end <= allocation)?;
    Some(begin..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_clean_covers_containing_lines_without_reaching_another_owner() {
        assert_eq!(range(0, 64, 8192, false), Some(0..128));
        assert_eq!(range(2048, 32, 8192, false), Some(2048..2176));
        assert_eq!(range(3072, 16, 8192, false), Some(3072..3200));
        assert_eq!(range(2560, 512, 8192, true), Some(2560..3072));
        assert_eq!(range(4096, 512, 8192, true), Some(4096..4608));
    }

    #[test]
    fn never_discards_partial_caller_cache_lines_or_walks_outside_backing() {
        assert_eq!(range(1, 64, 8192, true), None);
        assert_eq!(range(64, 63, 8192, true), None);
        assert_eq!(range(8192, 1, 8192, false), None);
        assert_eq!(range(128, usize::MAX, 8192, false), None);
        assert_eq!(range(4096, 0, 8192, true), Some(4096..4096));
        assert_eq!(range(128, 1, 129, false), None);
    }

    #[test]
    fn every_accepted_span_contains_the_request_and_stays_inside_the_allocation() {
        for offset in 0..=512 {
            for length in 0..=512 {
                if let Some(span) = range(offset, length, 512, false) {
                    assert!(span.start <= offset && span.end >= offset + length && span.end <= 512);
                    if length != 0 { assert!(span.start % ALIGN == 0 && span.end % ALIGN == 0); }
                }
            }
        }
    }
}
