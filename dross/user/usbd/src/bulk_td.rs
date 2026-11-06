//! Normal TRBs for one bulk TD, before the producer ring adds its cycle bit.

pub(crate) fn trbs(iova: u64, len: usize, max_packet: u32) -> Option<impl Iterator<Item = [u32; 4]>> {
    if len == 0 || max_packet == 0 {
        return None;
    }
    let end = iova.checked_add(len as u64)?;
    let mut at = iova;
    Some(core::iter::from_fn(move || {
        if at == end {
            return None;
        }
        let n = (0x10000 - (at & 0xffff)).min(end - at);
        let remaining = end - (at + n);
        // TD Size counts packets after this TRB, capped at 31. Omitting it
        // caused status-stage babble on the Deck's Cruzer; reads/writes pass
        // with it (results/deck-20261105-power/{quake-d,quake-e,usb-s3-a}).
        let packets = remaining.div_ceil(max_packet as u64).min(31) as u32;
        // Normal, interrupt on short packet, chain until the final IOC TRB.
        let flags = 1 << 10 | 1 << 2 | if remaining == 0 { 1 << 5 } else { 1 << 4 };
        let trb = [at as u32, (at >> 32) as u32, n as u32 | packets << 17, flags];
        at += n;
        Some(trb)
    }))
}

#[cfg(test)]
mod tests {
    use super::trbs;
    use alloc::vec::Vec;

    #[test]
    fn unaligned_td_crosses_64k_without_early_completion() {
        let td: Vec<_> = trbs(0x1_0000_fff0, 0x1_0211, 512).unwrap().collect();
        assert_eq!(td, [
            [0x0000_fff0, 1, 16 | 31 << 17, 1 << 10 | 1 << 2 | 1 << 4],
            [0x0001_0000, 1, 65536 | 2 << 17, 1 << 10 | 1 << 2 | 1 << 4],
            [0x0002_0000, 1, 513, 1 << 10 | 1 << 2 | 1 << 5],
        ]);
    }

    #[test]
    fn td_size_uses_endpoint_packets_including_partial_packet() {
        for (max_packet, expected) in [(64, 9), (512, 2), (1024, 1)] {
            let td: Vec<_> = trbs(0xfff0, 16 + 513, max_packet).unwrap().collect();
            assert_eq!(td.len(), 2);
            assert_eq!(td[0][2] >> 17, expected);
            assert_eq!(td[1][2] >> 17, 0);
        }
    }

    #[test]
    fn single_wrapper_has_no_remaining_packets_or_chain() {
        let td: Vec<_> = trbs(0x1000, 31, 512).unwrap().collect();
        assert_eq!(td, [[0x1000, 0, 31, 1 << 10 | 1 << 2 | 1 << 5]]);
    }

    #[test]
    fn invalid_td_is_rejected_before_publishing_any_trb() {
        assert!(trbs(0x1000, 31, 0).is_none());
        assert!(trbs(0x1000, 0, 512).is_none());
        assert!(trbs(u64::MAX - 15, 31, 512).is_none());
    }
}
