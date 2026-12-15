//! Fail-closed Fujitsu MBM29F016A transaction engine for the first VAIO CMS write.
//!
//! This module deliberately has no Dross handles, physical mapping, PCI access or executable hardware operation.
//! Its only public rewrite is the 64 KiB sector at offset `0x40000` of selected flash bank 1: logical flash sector
//! `0x0c`, which holds the normal CMS header. The caller must separately prove and select bank 1. Recovery CMS,
//! boot code, OEM tables, BIOS and the mode EEPROM are not addressable through this interface.

use sha2::{Digest, Sha256};

pub const WINDOW_BYTES: usize = 512 << 10;
pub const SECTOR_BYTES: usize = 64 << 10;
pub const NORMAL_HEADER_WINDOW_OFFSET: usize = 0x40000;
pub const FIRST_CHANGED_HEADER_BYTE: usize = 0x3f;
pub const LAST_CHANGED_HEADER_BYTE: usize = 0x56;
pub const CHANGED_HEADER_BYTES: usize = 24;
const ENVELOPE_MAGIC_BYTES: usize = 4;

pub const STOCK_SECTOR_SHA256: [u8; 32] = [
    0xa7, 0xa2, 0x07, 0xd6, 0x48, 0x74, 0x71, 0x99, 0xee, 0x19, 0xab, 0x5a, 0xf8, 0xec, 0xe8, 0x8f,
    0x49, 0xf3, 0x7e, 0x0e, 0x26, 0x42, 0xe9, 0x6d, 0xed, 0x42, 0xec, 0x34, 0xa1, 0x44, 0x28, 0x6e,
];
pub const CANDIDATE_SECTOR_SHA256: [u8; 32] = [
    0xf4, 0x7e, 0x00, 0x9b, 0x60, 0x62, 0x51, 0xea, 0x3a, 0x61, 0xb5, 0xf4, 0x57, 0x0b, 0x03, 0x07,
    0xaf, 0xcd, 0xee, 0x28, 0x27, 0xba, 0xb6, 0x80, 0x32, 0x52, 0xd3, 0xd1, 0xba, 0xcc, 0x12, 0x70,
];

const UNLOCK_1: usize = 0x555;
const UNLOCK_2: usize = 0x2aa;
const DQ7: u8 = 1 << 7;
const DQ5: u8 = 1 << 5;

/// Byte-wide selected-bank access. A hardware implementation, if separately admitted later, must use volatile
/// uncached loads/stores and keep this trait private to its fixed ROM-window mapping.
pub trait ByteFlash {
    fn read(&mut self, offset: usize) -> u8;
    fn write(&mut self, offset: usize, value: u8);

    /// Start a device-specific wall-clock bound in addition to the engine's
    /// fixed read-count bound. Models and other offline implementations do
    /// not need a clock; a live adapter must override both methods.
    fn start_poll(&mut self, _operation: PollOperation) {}
    fn poll_expired(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PollOperation {
    Erase,
    Program,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PollError {
    /// DQ7 still disagreed after DQ5 asserted and the required confirming read.
    Dq5,
    /// The caller's finite read budget expired.
    Timeout,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RewriteError {
    WrongLength,
    UnexpectedDelta {
        offset: usize,
    },
    WrongDeltaCount {
        observed: usize,
    },
    BaselineHashMismatch {
        observed: [u8; 32],
    },
    TargetHashMismatch {
        observed: [u8; 32],
    },
    BaselineMismatch {
        offset: usize,
        expected: u8,
        observed: u8,
    },
    Erase(PollError),
    EraseVerify {
        offset: usize,
        observed: u8,
    },
    Program {
        offset: usize,
        error: PollError,
    },
    FinalVerify {
        offset: usize,
        expected: u8,
        observed: u8,
    },
}

#[derive(Clone, Copy)]
struct RewritePolicy {
    baseline_sha256: [u8; 32],
    target_sha256: [u8; 32],
}

const FIRST_WRITE_POLICY: RewritePolicy = RewritePolicy {
    baseline_sha256: STOCK_SECTOR_SHA256,
    target_sha256: CANDIDATE_SECTOR_SHA256,
};

const STOCK_ROLLBACK_POLICY: RewritePolicy = RewritePolicy {
    baseline_sha256: CANDIDATE_SECTOR_SHA256,
    target_sha256: STOCK_SECTOR_SHA256,
};

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn authorize(policy: RewritePolicy, baseline: &[u8], target: &[u8]) -> Result<(), RewriteError> {
    if baseline.len() != SECTOR_BYTES || target.len() != SECTOR_BYTES {
        return Err(RewriteError::WrongLength);
    }

    let mut changes = 0;
    for (offset, (before, after)) in baseline.iter().zip(target).enumerate() {
        if before == after {
            continue;
        }
        changes += 1;
        if !(FIRST_CHANGED_HEADER_BYTE..=LAST_CHANGED_HEADER_BYTE).contains(&offset) {
            return Err(RewriteError::UnexpectedDelta { offset });
        }
    }
    if changes != CHANGED_HEADER_BYTES {
        return Err(RewriteError::WrongDeltaCount { observed: changes });
    }

    let observed = sha256(baseline);
    if observed != policy.baseline_sha256 {
        return Err(RewriteError::BaselineHashMismatch { observed });
    }
    let observed = sha256(target);
    if observed != policy.target_sha256 {
        return Err(RewriteError::TargetHashMismatch { observed });
    }
    Ok(())
}

/// Derive the sole admissible baseline from verified recovery. This cannot
/// accept a candidate from the boot bundle, disk, or a damaged live header.
pub fn guardian_candidate(recovery: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    use crate::guardian_report::{CANDIDATE_SHA256, CANDIDATE_VERSION, STOCK_SHA256};
    if recovery.len() != 460_773 || alloc::format!("{:x}", Sha256::digest(recovery)) != STOCK_SHA256
    {
        return None;
    }
    let mut candidate = recovery.to_vec();
    candidate[0x30..0x70].fill(0);
    candidate[0x30..0x30 + CANDIDATE_VERSION.len()].copy_from_slice(CANDIDATE_VERSION);
    if alloc::format!("{:x}", Sha256::digest(&candidate)) != CANDIDATE_SHA256 {
        return None;
    }
    authorize(
        STOCK_ROLLBACK_POLICY,
        &candidate[..SECTOR_BYTES],
        &recovery[..SECTOR_BYTES],
    )
    .ok()?;
    Some(candidate)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RewriteReport {
    pub command_writes: usize,
    pub poll_reads: usize,
    pub programmed_bytes: usize,
    pub verified_bytes: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirstWriteError {
    /// No flash command was issued. The fixed policy or live stock sector did
    /// not match, so no rescue was necessary.
    Refused {
        error: RewriteError,
        report: RewriteReport,
    },
    /// A bounded poll expired while the device might still be executing its
    /// embedded algorithm. Program/erase commands are ignored while busy, so
    /// software must not claim or attempt rescue until hardware reset has
    /// returned the part to read-array mode.
    BusyIndeterminate {
        error: RewriteError,
        report: RewriteReport,
    },
    /// The candidate transaction failed after a command, but the same engine
    /// immediately restored and verified the pinned stock bytes.
    Restored {
        write_error: RewriteError,
        write_report: RewriteReport,
        restore_report: RewriteReport,
    },
    /// Both the candidate transaction and its one bounded stock rescue failed.
    /// The caller must treat the flash as indeterminate and stop boot/storage.
    RestoreFailed {
        write_error: RewriteError,
        write_report: RewriteReport,
        restore_error: RewriteError,
        restore_report: RewriteReport,
    },
}

pub struct Engine<'a, I: ByteFlash> {
    io: &'a mut I,
    poll_limit: usize,
    report: RewriteReport,
}

impl<'a, I: ByteFlash> Engine<'a, I> {
    pub fn new(io: &'a mut I, poll_limit: usize) -> Self {
        Self {
            io,
            poll_limit,
            report: RewriteReport::default(),
        }
    }

    pub fn report(&self) -> RewriteReport {
        self.report
    }

    fn read(&mut self, offset: usize) -> u8 {
        self.io.read(offset)
    }

    fn command(&mut self, offset: usize, value: u8) {
        debug_assert!(offset < WINDOW_BYTES);
        self.io.write(offset, value);
        self.report.command_writes += 1;
    }

    fn reset(&mut self) {
        self.command(0, 0xf0);
    }

    /// Fujitsu's DQ7/DQ5 algorithm, bounded by an externally reviewed read count. A DQ5 assertion always receives
    /// the specified second DQ7 read before it is called an error.
    fn poll(&mut self, offset: usize, expected: u8) -> Result<(), PollError> {
        for _ in 0..self.poll_limit {
            let status = self.read(offset);
            self.report.poll_reads += 1;
            if status & DQ7 == expected & DQ7 {
                return Ok(());
            }
            if status & DQ5 != 0 {
                let confirm = self.read(offset);
                self.report.poll_reads += 1;
                return if confirm & DQ7 == expected & DQ7 {
                    Ok(())
                } else {
                    Err(PollError::Dq5)
                };
            }
            if self.io.poll_expired() {
                return Err(PollError::Timeout);
            }
        }
        Err(PollError::Timeout)
    }

    fn erase(&mut self) -> Result<(), PollError> {
        self.command(UNLOCK_1, 0xaa);
        self.command(UNLOCK_2, 0x55);
        self.command(UNLOCK_1, 0x80);
        self.command(UNLOCK_1, 0xaa);
        self.command(UNLOCK_2, 0x55);
        self.command(NORMAL_HEADER_WINDOW_OFFSET, 0x30);
        self.io.start_poll(PollOperation::Erase);
        self.poll(NORMAL_HEADER_WINDOW_OFFSET, 0xff)
    }

    fn program(&mut self, offset: usize, value: u8) -> Result<(), PollError> {
        debug_assert!(
            (NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES)
                .contains(&offset)
        );
        self.command(UNLOCK_1, 0xaa);
        self.command(UNLOCK_2, 0x55);
        self.command(UNLOCK_1, 0xa0);
        self.command(offset, value);
        self.io.start_poll(PollOperation::Program);
        self.poll(offset, value)
    }

    fn fail(&mut self, error: RewriteError) -> Result<RewriteReport, RewriteError> {
        // Request read-array mode. During a genuinely busy embedded operation
        // the part ignores this command; the higher-level first-write API
        // therefore classifies a bounded poll timeout as indeterminate and
        // requires hardware reset rather than attempting another command.
        self.reset();
        Err(error)
    }

    /// Rewrites exactly logical sector `0x0c` for the first, fixed banner-only trial. Before touching the device it
    /// requires the pinned stock and candidate hashes and exactly the known 24-byte header delta. It then compares
    /// every live byte with the stock sector. Authorization or baseline failures issue no command at all. Once erase
    /// begins, any failure issues F0 and stops; no later byte or sector is attempted. Success includes an
    /// erased-sector check and a full candidate readback.
    /// Performs the fixed first write and, if any flash command has already
    /// been issued when it fails, makes one immediate bounded attempt to put
    /// the exact stock sector back. The rescue is armed only by successful
    /// validation of the pinned stock/candidate pair; it accepts a partially
    /// erased or programmed live sector because that is precisely the state
    /// it exists to recover.
    pub fn rewrite_normal_header_with_rescue(
        &mut self,
        stock: &[u8],
        candidate: &[u8],
    ) -> Result<RewriteReport, FirstWriteError> {
        self.rewrite_with_rescue_policies(
            FIRST_WRITE_POLICY,
            STOCK_ROLLBACK_POLICY,
            stock,
            candidate,
        )
    }

    fn rewrite_with_rescue_policies(
        &mut self,
        forward: RewritePolicy,
        rollback: RewritePolicy,
        stock: &[u8],
        candidate: &[u8],
    ) -> Result<RewriteReport, FirstWriteError> {
        match self.rewrite_with_policy(forward, stock, candidate) {
            Ok(report) => Ok(report),
            Err(error) if self.report.command_writes == 0 => Err(FirstWriteError::Refused {
                error,
                report: self.report,
            }),
            Err(error @ RewriteError::Erase(PollError::Timeout))
            | Err(
                error @ RewriteError::Program {
                    error: PollError::Timeout,
                    ..
                },
            ) => Err(FirstWriteError::BusyIndeterminate {
                error,
                report: self.report,
            }),
            Err(write_error) => {
                let write_report = self.report;
                self.report = RewriteReport::default();
                if let Err(restore_error) = authorize(rollback, candidate, stock) {
                    return Err(FirstWriteError::RestoreFailed {
                        write_error,
                        write_report,
                        restore_error,
                        restore_report: self.report,
                    });
                }
                match self.rewrite_authorized_target(stock) {
                    Ok(restore_report) => Err(FirstWriteError::Restored {
                        write_error,
                        write_report,
                        restore_report,
                    }),
                    Err(restore_error) => Err(FirstWriteError::RestoreFailed {
                        write_error,
                        write_report,
                        restore_error,
                        restore_report: self.report,
                    }),
                }
            }
        }
    }

    /// Restores the same sector to the exact stock bytes. This is not a
    /// general writer: the only accepted live baseline is the pinned first
    /// candidate, and the only accepted target is the pinned stock sector.
    pub fn restore_stock_header(
        &mut self,
        candidate: &[u8],
        stock: &[u8],
    ) -> Result<RewriteReport, RewriteError> {
        self.rewrite_with_policy(STOCK_ROLLBACK_POLICY, candidate, stock)
    }

    /// After a hardware reset interrupted the first write, erase whatever is
    /// left in the fixed sector and restore the exact stock bytes. The caller
    /// must first prove that every byte outside this sector and the complete
    /// recovery CMS remain stock. The immutable candidate/stock pair is still
    /// reauthorized here; only the damaged live-sector baseline is waived.
    pub fn recover_stock_header_after_reset(
        &mut self,
        candidate: &[u8],
        stock: &[u8],
    ) -> Result<RewriteReport, RewriteError> {
        self.report = RewriteReport::default();
        authorize(STOCK_ROLLBACK_POLICY, candidate, stock)?;
        self.rewrite_authorized_target(stock)
    }

    fn rewrite_with_policy(
        &mut self,
        policy: RewritePolicy,
        stock: &[u8],
        candidate: &[u8],
    ) -> Result<RewriteReport, RewriteError> {
        self.report = RewriteReport::default();
        authorize(policy, stock, candidate)?;
        for (relative, expected) in stock.iter().copied().enumerate() {
            let observed = self.read(NORMAL_HEADER_WINDOW_OFFSET + relative);
            if observed != expected {
                return Err(RewriteError::BaselineMismatch {
                    offset: relative,
                    expected,
                    observed,
                });
            }
            self.report.verified_bytes += 1;
        }

        self.rewrite_authorized_target(candidate)
    }

    fn rewrite_authorized_target(
        &mut self,
        candidate: &[u8],
    ) -> Result<RewriteReport, RewriteError> {
        if let Err(error) = self.erase() {
            return self.fail(RewriteError::Erase(error));
        }
        self.reset();
        for relative in 0..SECTOR_BYTES {
            let observed = self.read(NORMAL_HEADER_WINDOW_OFFSET + relative);
            if observed != 0xff {
                return self.fail(RewriteError::EraseVerify {
                    offset: relative,
                    observed,
                });
            }
            self.report.verified_bytes += 1;
        }

        // Keep the normal envelope invalid across any interruption: program
        // the complete body first, then magic bytes 1..3, and byte 0 last.
        // Until the final byte succeeds the loader cannot mistake a partial
        // normal sector for a complete Qa[y envelope and should take its
        // independently preserved recovery path.
        for relative in (ENVELOPE_MAGIC_BYTES..SECTOR_BYTES)
            .chain(1..ENVELOPE_MAGIC_BYTES)
            .chain(core::iter::once(0))
        {
            let value = candidate[relative];
            if value == 0xff {
                continue;
            }
            if let Err(error) = self.program(NORMAL_HEADER_WINDOW_OFFSET + relative, value) {
                return self.fail(RewriteError::Program {
                    offset: relative,
                    error,
                });
            }
            self.report.programmed_bytes += 1;
        }
        self.reset();

        for (relative, expected) in candidate.iter().copied().enumerate() {
            let observed = self.read(NORMAL_HEADER_WINDOW_OFFSET + relative);
            if observed != expected {
                return self.fail(RewriteError::FinalVerify {
                    offset: relative,
                    expected,
                    observed,
                });
            }
            self.report.verified_bytes += 1;
        }
        Ok(self.report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn candidate_requires_the_whole_pinned_recovery_container() {
        for n in [0, SECTOR_BYTES, 460_772, 460_773, 460_774] {
            assert!(guardian_candidate(&vec![0; n]).is_none());
        }
    }

    #[test]
    #[ignore = "requires retained bank captures via VAIO_CMS_EVIDENCE"]
    fn candidate_from_real_recovery_is_exact() {
        let directory = std::path::PathBuf::from(std::env::var_os("VAIO_CMS_EVIDENCE").unwrap());
        let read = |bank| {
            std::fs::read(directory.join(alloc::format!(
                "transmeta-flash-bank{bank}-run1-20261213.bin"
            )))
            .unwrap()
        };
        let mut recovery = read(0)[0x10000..0x70000].to_vec();
        recovery.extend_from_slice(&read(1)[..460_773 - recovery.len()]);
        let candidate = guardian_candidate(&recovery).unwrap();
        assert_eq!(sha256(&candidate[..SECTOR_BYTES]), CANDIDATE_SECTOR_SHA256);
        let last = recovery.len() - 1;
        recovery[last] ^= 1;
        assert!(guardian_candidate(&recovery).is_none());
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum State {
        Array,
        Unlock1,
        Unlock2,
        Erase1,
        Erase2,
        Erase3,
        Program,
        BusyTimeout,
        BusyDq5,
    }

    struct Model {
        bytes: Vec<u8>,
        state: State,
        writes: Vec<(usize, u8)>,
        operations: usize,
        fail_operation: Option<(usize, PollError)>,
        corrupt_after_erase: Option<usize>,
        corrupt_final: Option<usize>,
    }

    impl Model {
        fn with_sector(sector: &[u8]) -> Self {
            let mut bytes = vec![0xff; WINDOW_BYTES];
            bytes[NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES]
                .copy_from_slice(sector);
            Self {
                bytes,
                state: State::Array,
                writes: Vec::new(),
                operations: 0,
                fail_operation: None,
                corrupt_after_erase: None,
                corrupt_final: None,
            }
        }

        fn finish_operation(&mut self) {
            self.operations += 1;
            let failure = self
                .fail_operation
                .filter(|(operation, _)| *operation == self.operations)
                .map(|(_, error)| error);
            self.state = match failure {
                Some(PollError::Timeout) => State::BusyTimeout,
                Some(PollError::Dq5) => State::BusyDq5,
                None => State::Array,
            };
        }
    }

    impl ByteFlash for Model {
        fn read(&mut self, offset: usize) -> u8 {
            match self.state {
                State::BusyTimeout => (self.bytes[offset] ^ DQ7) & !DQ5,
                State::BusyDq5 => (self.bytes[offset] ^ DQ7) | DQ5,
                _ => {
                    if let Some(relative) = self.corrupt_final
                        && offset == NORMAL_HEADER_WINDOW_OFFSET + relative
                        && self.writes.iter().any(|(_, value)| *value == 0xa0)
                    {
                        return self.bytes[offset] ^ 1;
                    }
                    self.bytes[offset]
                }
            }
        }

        fn write(&mut self, offset: usize, value: u8) {
            self.writes.push((offset, value));
            if (offset, value) == (0, 0xf0) {
                self.state = State::Array;
                return;
            }
            match self.state {
                State::Array => {
                    assert_eq!((offset, value), (UNLOCK_1, 0xaa));
                    self.state = State::Unlock1;
                }
                State::Unlock1 => {
                    assert_eq!((offset, value), (UNLOCK_2, 0x55));
                    self.state = State::Unlock2;
                }
                State::Unlock2 if (offset, value) == (UNLOCK_1, 0x80) => self.state = State::Erase1,
                State::Unlock2 if (offset, value) == (UNLOCK_1, 0xa0) => {
                    self.state = State::Program
                }
                State::Erase1 => {
                    assert_eq!((offset, value), (UNLOCK_1, 0xaa));
                    self.state = State::Erase2;
                }
                State::Erase2 => {
                    assert_eq!((offset, value), (UNLOCK_2, 0x55));
                    self.state = State::Erase3;
                }
                State::Erase3 => {
                    assert_eq!((offset, value), (NORMAL_HEADER_WINDOW_OFFSET, 0x30));
                    self.bytes
                        [NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES]
                        .fill(0xff);
                    if let Some(relative) = self.corrupt_after_erase {
                        self.bytes[NORMAL_HEADER_WINDOW_OFFSET + relative] = 0xfe;
                    }
                    self.finish_operation();
                }
                State::Program => {
                    assert!(
                        (NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES)
                            .contains(&offset)
                    );
                    self.bytes[offset] &= value;
                    self.finish_operation();
                }
                other => panic!("unexpected write {offset:#x}={value:#x} in {other:?}"),
            }
        }
    }

    fn candidate_for(stock: &[u8]) -> Vec<u8> {
        let mut candidate = stock.to_vec();
        for (index, byte) in candidate[FIRST_CHANGED_HEADER_BYTE..=LAST_CHANGED_HEADER_BYTE]
            .iter_mut()
            .enumerate()
        {
            *byte ^= (index as u8).wrapping_add(1);
        }
        candidate
    }

    fn policy_for(stock: &[u8], candidate: &[u8]) -> RewritePolicy {
        RewritePolicy {
            baseline_sha256: sha256(stock),
            target_sha256: sha256(candidate),
        }
    }

    fn rewrite_test(
        model: &mut Model,
        poll_limit: usize,
        stock: &[u8],
        candidate: &[u8],
    ) -> Result<RewriteReport, RewriteError> {
        Engine::new(model, poll_limit).rewrite_with_policy(
            policy_for(stock, candidate),
            stock,
            candidate,
        )
    }

    fn rescue_test(
        model: &mut Model,
        poll_limit: usize,
        stock: &[u8],
        candidate: &[u8],
    ) -> Result<RewriteReport, FirstWriteError> {
        Engine::new(model, poll_limit).rewrite_with_rescue_policies(
            policy_for(stock, candidate),
            policy_for(candidate, stock),
            stock,
            candidate,
        )
    }

    #[test]
    fn exact_sector_only_and_full_readback() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        let report = rewrite_test(&mut model, 32, &stock, &candidate).unwrap();
        assert_eq!(
            &model.writes[..6],
            &[
                (UNLOCK_1, 0xaa),
                (UNLOCK_2, 0x55),
                (UNLOCK_1, 0x80),
                (UNLOCK_1, 0xaa),
                (UNLOCK_2, 0x55),
                (NORMAL_HEADER_WINDOW_OFFSET, 0x30),
            ]
        );
        assert_eq!(report.programmed_bytes, CHANGED_HEADER_BYTES);
        assert_eq!(report.verified_bytes, SECTOR_BYTES * 3);
        assert_eq!(report.command_writes, 6 + 1 + CHANGED_HEADER_BYTES * 4 + 1);
        assert_eq!(
            &model.bytes[NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES],
            candidate.as_slice()
        );
        assert_eq!(model.writes.last(), Some(&(0, 0xf0)));
    }

    #[test]
    fn envelope_magic_is_programmed_last() {
        let mut stock = vec![0xff; SECTOR_BYTES];
        stock[..ENVELOPE_MAGIC_BYTES].copy_from_slice(&[0x51, 0x61, 0x5b, 0x79]);
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        rewrite_test(&mut model, 32, &stock, &candidate).unwrap();
        let programmed: Vec<_> = model
            .writes
            .windows(4)
            .filter_map(|writes| {
                (writes[0] == (UNLOCK_1, 0xaa)
                    && writes[1] == (UNLOCK_2, 0x55)
                    && writes[2] == (UNLOCK_1, 0xa0))
                    .then_some(writes[3])
            })
            .collect();
        assert_eq!(
            &programmed[programmed.len() - ENVELOPE_MAGIC_BYTES..],
            &[
                (NORMAL_HEADER_WINDOW_OFFSET + 1, 0x61),
                (NORMAL_HEADER_WINDOW_OFFSET + 2, 0x5b),
                (NORMAL_HEADER_WINDOW_OFFSET + 3, 0x79),
                (NORMAL_HEADER_WINDOW_OFFSET, 0x51),
            ]
        );
    }

    #[test]
    fn mismatch_and_wrong_length_issue_no_command() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        model.bytes[NORMAL_HEADER_WINDOW_OFFSET + 7] = 0;
        let error = rewrite_test(&mut model, 32, &stock, &candidate).unwrap_err();
        assert_eq!(
            error,
            RewriteError::BaselineMismatch {
                offset: 7,
                expected: 0xff,
                observed: 0
            }
        );
        assert!(model.writes.is_empty());

        let mut model = Model::with_sector(&stock);
        assert_eq!(
            Engine::new(&mut model, 32).rewrite_with_policy(
                policy_for(&stock, &candidate),
                &stock[..SECTOR_BYTES - 1],
                &candidate,
            ),
            Err(RewriteError::WrongLength)
        );
        assert!(model.writes.is_empty());
    }

    #[test]
    fn first_write_policy_and_delta_fail_before_commands() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        assert!(matches!(
            Engine::new(&mut model, 32)
                .rewrite_with_policy(FIRST_WRITE_POLICY, &stock, &candidate,),
            Err(RewriteError::BaselineHashMismatch { .. })
        ));
        assert!(model.writes.is_empty());

        let mut escaped = candidate.clone();
        escaped[LAST_CHANGED_HEADER_BYTE + 1] ^= 1;
        assert_eq!(
            authorize(policy_for(&stock, &escaped), &stock, &escaped),
            Err(RewriteError::UnexpectedDelta {
                offset: LAST_CHANGED_HEADER_BYTE + 1
            })
        );
        assert_eq!(
            authorize(policy_for(&stock, &stock), &stock, &stock),
            Err(RewriteError::WrongDeltaCount { observed: 0 })
        );
    }

    #[test]
    fn dq5_and_timeout_stop_and_reset() {
        for expected in [PollError::Dq5, PollError::Timeout] {
            let stock = vec![0xff; SECTOR_BYTES];
            let candidate = candidate_for(&stock);
            let mut model = Model::with_sector(&stock);
            model.fail_operation = Some((1, expected));
            let error = rewrite_test(&mut model, 3, &stock, &candidate).unwrap_err();
            assert_eq!(error, RewriteError::Erase(expected));
            assert_eq!(model.writes.last(), Some(&(0, 0xf0)));
            assert_eq!(model.state, State::Array);
        }
    }

    #[test]
    fn program_failure_stops_before_later_bytes_and_resets() {
        for expected in [PollError::Dq5, PollError::Timeout] {
            let stock = vec![0xff; SECTOR_BYTES];
            let candidate = candidate_for(&stock);
            let mut model = Model::with_sector(&stock);
            model.fail_operation = Some((2, expected));
            let error = rewrite_test(&mut model, 3, &stock, &candidate).unwrap_err();
            assert_eq!(
                error,
                RewriteError::Program {
                    offset: FIRST_CHANGED_HEADER_BYTE,
                    error: expected
                }
            );
            assert_eq!(model.operations, 2);
            assert_eq!(model.writes.last(), Some(&(0, 0xf0)));
            assert_eq!(model.state, State::Array);
        }
    }

    #[test]
    fn erase_and_final_verify_failures_reset() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut erase = Model::with_sector(&stock);
        erase.corrupt_after_erase = Some(9);
        assert_eq!(
            rewrite_test(&mut erase, 32, &stock, &candidate),
            Err(RewriteError::EraseVerify {
                offset: 9,
                observed: 0xfe
            })
        );
        assert_eq!(erase.writes.last(), Some(&(0, 0xf0)));

        let mut verify = Model::with_sector(&stock);
        verify.corrupt_final = Some(FIRST_CHANGED_HEADER_BYTE);
        let expected = candidate[FIRST_CHANGED_HEADER_BYTE];
        assert_eq!(
            rewrite_test(&mut verify, 32, &stock, &candidate),
            Err(RewriteError::FinalVerify {
                offset: FIRST_CHANGED_HEADER_BYTE,
                expected,
                observed: expected ^ 1,
            })
        );
        assert_eq!(verify.writes.last(), Some(&(0, 0xf0)));
    }

    #[test]
    fn post_command_failure_restores_and_verifies_stock() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        model.fail_operation = Some((2, PollError::Dq5));
        let outcome = rescue_test(&mut model, 32, &stock, &candidate).unwrap_err();
        let FirstWriteError::Restored {
            write_error,
            write_report,
            restore_report,
        } = outcome
        else {
            panic!("expected a verified stock rescue, got {outcome:?}");
        };
        assert!(matches!(write_error, RewriteError::Program { .. }));
        assert!(write_report.command_writes > 0);
        assert_eq!(restore_report.verified_bytes, SECTOR_BYTES * 2);
        assert_eq!(
            &model.bytes[NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES],
            stock.as_slice()
        );
        assert_eq!(model.writes.last(), Some(&(0, 0xf0)));
    }

    #[test]
    fn precommand_refusal_does_not_attempt_rescue() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        model.bytes[NORMAL_HEADER_WINDOW_OFFSET + 7] = 0;
        assert!(matches!(
            rescue_test(&mut model, 32, &stock, &candidate),
            Err(FirstWriteError::Refused {
                error: RewriteError::BaselineMismatch { offset: 7, .. },
                report: RewriteReport {
                    command_writes: 0,
                    ..
                }
            })
        ));
        assert!(model.writes.is_empty());
    }

    #[test]
    fn poll_timeout_does_not_issue_a_rescue_command() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        model.fail_operation = Some((2, PollError::Timeout));
        let forward = policy_for(&stock, &candidate);
        let rollback = policy_for(&candidate, &stock);
        let outcome = Engine::new(&mut model, 3)
            .rewrite_with_rescue_policies(forward, rollback, &stock, &candidate)
            .unwrap_err();
        assert!(matches!(
            outcome,
            FirstWriteError::BusyIndeterminate {
                error: RewriteError::Program {
                    error: PollError::Timeout,
                    ..
                },
                ..
            }
        ));
        assert_eq!(model.operations, 2);
    }

    #[test]
    fn failed_rescue_reports_indeterminate_state_and_stops() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let forward = policy_for(&stock, &candidate);
        let rollback = policy_for(&candidate, &stock);
        // Forward operation 2 receives a confirmed DQ5 failure, which admits
        // rescue. Rescue erase operation 3 then times out.
        struct FailRescue(Model);
        impl ByteFlash for FailRescue {
            fn read(&mut self, offset: usize) -> u8 {
                self.0.read(offset)
            }
            fn write(&mut self, offset: usize, value: u8) {
                self.0.write(offset, value);
                if self.0.operations == 2 {
                    self.0.fail_operation = Some((3, PollError::Timeout));
                }
            }
        }
        let mut inner = Model::with_sector(&stock);
        inner.fail_operation = Some((2, PollError::Dq5));
        let mut model = FailRescue(inner);
        let outcome = Engine::new(&mut model, 3)
            .rewrite_with_rescue_policies(forward, rollback, &stock, &candidate)
            .unwrap_err();
        assert!(matches!(
            outcome,
            FirstWriteError::RestoreFailed {
                restore_error: RewriteError::Erase(PollError::Timeout),
                ..
            }
        ));
        assert_eq!(model.0.writes.last(), Some(&(0, 0xf0)));
    }

    #[test]
    fn post_reset_recovery_accepts_partial_sector_but_only_fixed_stock_target() {
        let stock = vec![0xff; SECTOR_BYTES];
        let candidate = candidate_for(&stock);
        let mut model = Model::with_sector(&stock);
        model.bytes[NORMAL_HEADER_WINDOW_OFFSET + 0x1234] = 0;
        let report = Engine::new(&mut model, 32)
            .rewrite_authorized_target(&stock)
            .unwrap();
        assert_eq!(report.verified_bytes, SECTOR_BYTES * 2);
        assert_eq!(
            &model.bytes[NORMAL_HEADER_WINDOW_OFFSET..NORMAL_HEADER_WINDOW_OFFSET + SECTOR_BYTES],
            stock.as_slice()
        );

        let mut model = Model::with_sector(&candidate);
        let mut wrong_stock = stock.clone();
        wrong_stock[0] = 0;
        assert!(matches!(
            Engine::new(&mut model, 32).recover_stock_header_after_reset(&candidate, &wrong_stock),
            Err(RewriteError::UnexpectedDelta { offset: 0 })
        ));
        assert!(model.writes.is_empty());
    }
}
