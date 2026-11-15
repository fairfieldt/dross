//! The block channel (user/fsd/README.md, "Block channel"): RESET, which a client's new run sends first on a channel
//! that an earlier run of it used (DRIVER-RESTART.md, "Clients reconnect").
//!
//! An init-wired block channel (`@disk=block`) outlives its client: when fsd crashes, requests it sent may still be
//! queued, or answered with replies it never read, and the provider gave its window only once. A new run sends RESET
//! with a nonce before anything else. The provider answers, in order, everything queued before it (as a disk finishes
//! writes already issued), then answers RESET with `RESET_REPLY` and the nonce, and takes the client as new: its next
//! INFO carries the window again. The client discards every reply until that one, and touches the window only after it.

/// RESET's op: `u8 5, u64 nonce`.
pub const RESET: u8 = 5;
/// The first word of RESET's reply, `i64 RESET_REPLY, u64 nonce`: no status a provider sends looks like it.
pub const RESET_REPLY: i64 = i64::from_le_bytes(*b"blkreset");

pub fn reset_request(nonce: u64) -> [u8; 9] {
    let mut out = [0u8; 9];
    out[0] = RESET;
    out[1..].copy_from_slice(&nonce.to_le_bytes());
    out
}

/// The nonce of a RESET request, if `request` is one.
pub fn reset_nonce(request: &[u8]) -> Option<u64> {
    (request.len() == 9 && request[0] == RESET).then(|| u64::from_le_bytes(request[1..9].try_into().unwrap()))
}

pub fn reset_reply(nonce: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&RESET_REPLY.to_le_bytes());
    out[8..].copy_from_slice(&nonce.to_le_bytes());
    out
}

/// Whether `reply` answers this client's RESET with `nonce`; any other is owed to an earlier run, and dropped.
pub fn is_reset_reply(reply: &[u8], nonce: u64) -> bool {
    reply == reset_reply(nonce)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_round_trips_and_no_ordinary_reply_passes_for_it() {
        assert_eq!(reset_nonce(&reset_request(0x1234_5678_9abc)), Some(0x1234_5678_9abc));
        assert_eq!(reset_nonce(&[5]), None);
        assert_eq!(reset_nonce(&[4, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert!(is_reset_reply(&reset_reply(7), 7));
        assert!(!is_reset_reply(&reset_reply(7), 8), "another run's RESET");
        // GENERATION's reply is 16 bytes too: status 0, then the count.
        let mut generation = [0u8; 16];
        generation[8..].copy_from_slice(&7u64.to_le_bytes());
        assert!(!is_reset_reply(&generation, 7));
        assert!(!is_reset_reply(&(-22i64).to_le_bytes(), 7));
    }
}
