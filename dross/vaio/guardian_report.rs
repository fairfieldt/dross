//! One copied, handle-free channel message. Both init and the post-storage saver
//! validate it. The sender's exclusive channel and exit establish provenance.
//! SHA-256 detects corruption, not a dishonest guardian.
use alloc::{collections::BTreeMap, vec::Vec};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 4] = b"RBG1";
const HEADER: usize = 4 + 4 + 8 + 32;
pub const MAX_FRAME: usize = 32 << 10;
const _: () = assert!(MAX_FRAME <= dross_abi::MSG_BYTES);
pub const STOCK_SHA256: &str = "fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e";
pub const CANDIDATE_SHA256: &str =
    "f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d";
#[allow(dead_code)] // Used only by the producer.
pub const CANDIDATE_VERSION: &[u8] = b"20020207 23:55 dross trial 4.3.0#7";

fn success(report: &[u8]) -> Option<()> {
    let text = core::str::from_utf8(report).ok()?;
    if !text.starts_with("transmeta_romctl=1\noperation=rollback-guard\n")
        || !text.ends_with("\nfinal_safe=1\nconfirmed=1\n")
    {
        return None;
    }
    let mut fields = BTreeMap::new();
    for line in text.strip_suffix('\n')?.split('\n') {
        let (key, value) = line.split_once('=')?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || value.is_empty()
            || !value.bytes().all(|b| b.is_ascii_graphic() && b != b'=')
            || fields.insert(key, value).is_some()
            || key.contains("refused")
            || key.contains("error")
        {
            return None;
        }
    }
    for (key, expected) in [
        ("identity_expected", "1"),
        ("initial_exact", "1"),
        ("running_cms_banner_exact", "1"),
        ("rollback_bios_exact", "1"),
        ("rollback_protected_ranges_exact", "1"),
        ("rollback_recovery_sha256", STOCK_SHA256),
        ("rollback_recovery_exact", "1"),
        ("candidate_sha256", CANDIDATE_SHA256),
        ("candidate_derived_from_recovery", "1"),
        ("candidate_derived_changed_bytes", "24"),
        ("candidate_hash_exact", "1"),
        ("rollback_bank0_repeat_equal", "1"),
        ("rollback_bank1_repeat_equal", "1"),
        ("rollback_bank2_repeat_equal", "1"),
        ("a1_final", "06,06,06,06"),
    ] {
        if fields.get(key).copied() != Some(expected) {
            return None;
        }
    }
    let get = |key: &str| fields.get(key).copied();
    match (
        get("rollback_action")?,
        get("rollback_live_sector_stock")?,
        get("rollback_live_sector_candidate")?,
        get("running_cms_recovery")?,
    ) {
        ("none-stock", "1", "0", "0")
            if get("rollback_erase_commands") == Some("0")
                && get("rollback_program_commands") == Some("0")
                && get("rollback_commands").is_none() =>
        {
            Some(())
        }
        ("stock-restored", "0", "1", "0" | "1") | ("stock-restored", "0", "0", "1")
            if get("rollback_stock_exact") == Some("1")
                && get("rollback_stock_second_read_exact") == Some("1")
                && get("rollback_after_explicit_06_register_exact") == Some("1")
                && get("rollback_after_explicit_06_bios_exact") == Some("1")
                && get("rollback_commands")?.parse::<u32>().ok()? > 0 =>
        {
            Some(())
        }
        _ => None,
    }
}

#[allow(dead_code)] // Only the producer constructs frames.
pub fn encode(epoch: u64, report: &[u8]) -> Option<Vec<u8>> {
    let length = HEADER.checked_add(report.len())?;
    if length > MAX_FRAME || epoch == 0 {
        return None;
    }
    success(report)?;
    let mut frame = Vec::with_capacity(length);
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&(length as u32).to_le_bytes());
    frame.extend_from_slice(&epoch.to_le_bytes());
    frame.extend_from_slice(&Sha256::digest(report));
    frame.extend_from_slice(report);
    Some(frame)
}

pub fn decode(epoch: u64, frame: &[u8]) -> Option<&[u8]> {
    if !(HEADER..=MAX_FRAME).contains(&frame.len())
        || epoch == 0
        || frame[..4] != *MAGIC
        || frame[4..8] != (frame.len() as u32).to_le_bytes()
        || frame[8..16] != epoch.to_le_bytes()
    {
        return None;
    }
    let report = &frame[HEADER..];
    if frame[16..HEADER] != Sha256::digest(report)[..] {
        return None;
    }
    success(report)?;
    Some(report)
}

/// Accept exactly one report and require the sender's end to be closed.
/// Oversized messages and messages carrying handles fail the first read.
pub fn receive(
    epoch: u64,
    mut read: impl FnMut(&mut [u8]) -> Result<(usize, usize), dross_abi::Error>,
) -> Option<Vec<u8>> {
    let mut frame = alloc::vec![0; MAX_FRAME];
    let (count, 0) = read(&mut frame).ok()? else {
        return None;
    };
    if count > MAX_FRAME || read(&mut []) != Err(dross_abi::Error::PeerClosed) {
        return None;
    }
    frame.truncate(count);
    decode(epoch, &frame)?;
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use dross_abi::Error::{BufferTooSmall, PeerClosed, TimedOut};

    fn report() -> String {
        alloc::format!(
            "transmeta_romctl=1\noperation=rollback-guard\nidentity_expected=1\ninitial_exact=1\n\
            running_cms_banner_exact=1\nrunning_cms_recovery=0\nrollback_bios_exact=1\n\
            rollback_protected_ranges_exact=1\nrollback_recovery_sha256={STOCK_SHA256}\n\
            rollback_recovery_exact=1\ncandidate_sha256={CANDIDATE_SHA256}\ncandidate_derived_from_recovery=1\ncandidate_derived_changed_bytes=24\ncandidate_hash_exact=1\n\
            rollback_bank0_repeat_equal=1\nrollback_bank1_repeat_equal=1\nrollback_bank2_repeat_equal=1\n\
            rollback_live_sector_stock=1\nrollback_live_sector_candidate=0\nrollback_action=none-stock\n\
            rollback_erase_commands=0\nrollback_program_commands=0\na1_final=06,06,06,06\nfinal_safe=1\nconfirmed=1\n"
        )
    }

    #[test]
    fn length_epoch_and_every_byte_are_bound() {
        let text = report();
        let mut frame = encode(42, text.as_bytes()).unwrap();
        assert_eq!(decode(42, &frame), Some(text.as_bytes()));
        assert!(encode(0, text.as_bytes()).is_none());
        assert!(decode(41, &frame).is_none());
        for i in 0..frame.len() {
            assert!(decode(42, &frame[..i]).is_none());
            frame[i] ^= 1;
            assert!(decode(42, &frame).is_none());
            frame[i] ^= 1;
        }
        frame.push(0);
        assert!(decode(42, &frame).is_none());
        let padded = text.replace(
            "a1_final=",
            &alloc::format!("padding={}\na1_final=", "x".repeat(MAX_FRAME)),
        );
        assert!(encode(42, padded.as_bytes()).is_none());
    }

    #[test]
    fn no_missing_extra_oversized_or_handle_bearing_message() {
        let frame = encode(42, report().as_bytes()).unwrap();
        let take = |first, next| {
            receive(42, |buf| {
                if buf.is_empty() {
                    return next;
                }
                buf[..frame.len()].copy_from_slice(&frame);
                first
            })
        };
        let ok = Ok((frame.len(), 0));
        assert_eq!(take(ok, Err(PeerClosed)), Some(frame.clone()));
        for bad in [
            Err(PeerClosed),
            Err(TimedOut),
            Err(BufferTooSmall),
            Ok((0, 0)),
            Ok((frame.len(), 1)),
            Ok((MAX_FRAME + 1, 0)),
        ] {
            assert!(take(bad, Err(PeerClosed)).is_none());
        }
        for bad in [ok, Ok((0, 0)), Err(BufferTooSmall), Err(TimedOut)] {
            assert!(take(ok, bad).is_none());
        }
    }

    #[test]
    fn wrong_operation_duplicate_or_refusal_is_never_a_success() {
        let text = report();
        for (from, to) in [
            ("rollback-guard", "preflight"),
            ("confirmed=1", "confirmed=0"),
            ("final_safe=1", "final_safe=0\nfinal_safe=1"),
            ("running_cms_recovery=0", "running_cms_recovery=1"),
            ("a1_final=06", "a1_final=02"),
            (
                "rollback_bank0_repeat_equal=1",
                "rollback_bank0_repeat_equal=0",
            ),
            ("rollback_erase_commands=0", "rollback_erase_commands=1"),
            (
                "initial_exact=1",
                "initial_exact=1\nrollback_guard_refused=1",
            ),
            ("initial_exact=1", "initial_exact=1\r"),
            ("initial_exact=1", "initial_exact=1\0"),
        ] {
            assert!(
                encode(42, text.replace(from, to).as_bytes()).is_none(),
                "{to}"
            );
        }
    }

    #[test]
    fn a_partial_baseline_requires_recovery_and_two_stock_reads() {
        let restored = report()
            .replace("rollback_live_sector_stock=1", "rollback_live_sector_stock=0")
            .replace("none-stock\nrollback_erase_commands=0\nrollback_program_commands=0",
                     "stock-restored\nrollback_commands=10\nrollback_stock_exact=1\nrollback_stock_second_read_exact=1\n\
                      rollback_after_explicit_06_register_exact=1\nrollback_after_explicit_06_bios_exact=1");
        assert!(encode(3, restored.as_bytes()).is_none());
        for valid in [
            restored.replace("running_cms_recovery=0", "running_cms_recovery=1"),
            restored.replace(
                "rollback_live_sector_candidate=0",
                "rollback_live_sector_candidate=1",
            ),
        ] {
            assert!(encode(3, valid.as_bytes()).is_some());
            let bad = valid.replace("second_read_exact=1", "second_read_exact=0");
            assert!(encode(3, bad.as_bytes()).is_none());
        }
    }
}
