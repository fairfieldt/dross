//! One copied, handle-free channel message. Both init and the post-storage saver
//! validate it. The sender's exclusive channel and exit establish provenance.
//! SHA-256 detects corruption, not a dishonest guardian.
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 4] = b"RBG1";
pub type Nonce = [u8; 16];
const HEADER: usize = 4 + 4 + 16 + 32;
pub const MAX_FRAME: usize = 32 << 10;
const _: () = assert!(MAX_FRAME <= dross_abi::MSG_BYTES);
pub const STOCK_SHA256: &str = "fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e";
pub const CANDIDATE_SHA256: &str =
    "f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d";
pub const AUTHORIZED_WRITE_TOKEN: &str =
    "NORMAL-0C-f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d-ONCE";
#[allow(dead_code)] // Used only by the producer.
pub const CANDIDATE_VERSION: &[u8] = b"20020207 23:55 dross trial 4.3.0#7";
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Qualify,
    Resident,
    WriterWithheld,
    WriterAuthorized,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Qualify => "qualify",
            Self::Resident => "resident",
            Self::WriterWithheld => "writer-withheld",
            Self::WriterAuthorized => "writer-authorized",
        }
    }

    pub const fn is_writer(self) -> bool {
        matches!(self, Self::WriterWithheld | Self::WriterAuthorized)
    }

    #[allow(dead_code)] // The init copy only constructs modes; the saver parses them.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "qualify" => Some(Self::Qualify),
            "resident" => Some(Self::Resident),
            "writer-withheld" => Some(Self::WriterWithheld),
            "writer-authorized" => Some(Self::WriterAuthorized),
            _ => None,
        }
    }
}

pub fn nonce_hex(nonce: &Nonce) -> String {
    nonce.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[allow(dead_code)] // The init copy only formats nonces; the saver parses them.
pub fn parse_nonce(text: &str) -> Option<Nonce> {
    if text.len() != 32
        || !text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let mut nonce = [0; 16];
    for (i, byte) in nonce.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    nonce.iter().any(|byte| *byte != 0).then_some(nonce)
}

fn success(mode: Mode, nonce: &Nonce, report: &[u8]) -> Option<()> {
    let text = core::str::from_utf8(report).ok()?;
    let writer = mode.is_writer();
    let operation = if writer {
        "first-write"
    } else {
        "rollback-guard"
    };
    let confirmation = if mode == Mode::WriterWithheld { "0" } else { "1" };
    if !text.starts_with(&format!("transmeta_romctl=1\noperation={operation}\n"))
        || !text.ends_with(&format!("\nfinal_safe=1\nconfirmed={confirmation}\n"))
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
                && !(mode == Mode::WriterWithheld
                    && key == "first_write_refused_before_bank_select")
            || key.contains("error")
        {
            return None;
        }
    }
    let expected_nonce = nonce_hex(nonce);
    let slot_key = if writer {
        "writer_slot"
    } else {
        "guardian_slot"
    };
    let slot = fields.get(slot_key).copied()?;
    if (matches!(mode, Mode::Qualify | Mode::WriterWithheld | Mode::WriterAuthorized)
        && slot != "trial")
        || (mode == Mode::Resident && !matches!(slot, "boot" | "previous" | "trial"))
    {
        return None;
    }
    if writer {
        if mode == Mode::WriterAuthorized {
            for (key, expected) in [
                ("transmeta_romctl", "1"),
                ("operation", "first-write"),
                ("flash_commands", "fixed-normal-sector-write-with-stock-rescue"),
                ("flash_sector", "0x0c"),
                ("restore_value", "0x06"),
                ("writer_mode", "writer-authorized"),
                ("writer_nonce", expected_nonce.as_str()),
                ("writer_slot", "trial"),
                ("identity_expected", "1"),
                ("initial_exact", "1"),
                ("running_cms_banner_exact", "1"),
                ("running_cms_recovery", "0"),
                ("trial_watchdog", "02000085"),
                ("trial_watchdog_300s_exact", "1"),
                ("trial_watchdog_safe", "1"),
                ("first_write_pmu_identity_exact", "1"),
                ("baseline_bank3_sha256", "c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce"),
                ("baseline_bank3_exact", "1"),
                ("write_authorization_exact", "1"),
                ("writer_present", "1"),
                ("hardware_write_authorized", "1"),
                ("live_bios_sha256", "c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce"),
                ("live_bios_exact", "1"),
                ("live_normal_recovery_equal", "1"),
                ("live_normal_recovery_exact", "1"),
                ("live_normal_slot_tail_exact", "1"),
                ("candidate_banner_only", "1"),
                ("candidate_changed_bytes", "24"),
                ("candidate_hash_exact", "1"),
                ("candidate_sector_changed_bytes", "24"),
                ("candidate_sector_exact", "1"),
                ("planned_changed_sector_mask", "0x00001000"),
                ("planned_changed_sector_count", "1"),
                ("planned_header_sector_only", "1"),
                ("recovery_write_allowlisted", "0"),
                ("boot_oem_bios_write_allowlisted", "0"),
                ("preflight_plan_exact", "1"),
                ("preflight_supported", "1"),
                ("preflight_all_bank_hashes_exact", "1"),
                ("preflight_all_bank_repeats_equal", "1"),
                ("first_write_preflight_exact", "1"),
                ("first_write_immediate_protection_exact", "1"),
                ("first_write_stock_bank1_exact", "1"),
                ("first_write_candidate_bank1_plan_exact", "1"),
                ("first_write_selected_stock_exact", "1"),
                ("first_write_result", "candidate"),
                ("first_write_bank1_sha256", "aa415eab12f51dc86a8fc6fdfe33a1cb53fdf8be1b5e7bfcbbfd55fbbd06f2f4"),
                ("first_write_programmed_bytes", "65052"),
                ("first_write_verified_bytes", "196608"),
                ("first_write_candidate_exact", "1"),
                ("first_write_after_explicit_06_register_exact", "1"),
                ("first_write_after_explicit_06_bios_exact", "1"),
                ("isa_47_readbacks", "47,47,47,47"),
                ("isa_identity_expected", "1"),
                ("flash_write_decode_exact", "1"),
                ("protection_repeats_equal", "1"),
                ("all_groups_unprotected", "1"),
                ("normal_groups_3_4_unprotected", "1"),
                ("flash_command_writes", "24"),
                ("erase_commands", "0"),
                ("program_commands", "0"),
                ("protection_probe_supported", "1"),
                ("a1_final", "06,06,06,06"),
                ("pci_config_data_writes", "28"),
                ("final_safe", "1"),
                ("confirmed", "1"),
            ] {
                if fields.get(key).copied() != Some(expected) {
                    return None;
                }
            }
            let command_writes = fields.get("first_write_flash_command_writes")?.parse::<usize>().ok()?;
            if command_writes != 260_216
                || fields.get("live_normal_sha256").copied() != Some(STOCK_SHA256)
                || fields.get("live_recovery_sha256").copied() != Some(STOCK_SHA256)
                || fields.get("candidate_sha256").copied() != Some(CANDIDATE_SHA256)
                || fields.get("candidate_sector_sha256").copied()
                    != Some("f47e009b606251ea3a61b5f4570b0307afcdee2827bab6803252d3d1bacc1270")
            {
                return None;
            }
            let header = "transmeta_romctl=1\noperation=first-write\n\
                flash_commands=fixed-normal-sector-write-with-stock-rescue\n\
                flash_sector=0x0c\nrestore_value=0x06\n";
            let ending = "\na1_final=06,06,06,06\npci_config_data_writes=28\n\
                final_safe=1\nconfirmed=1\n";
            return (text.starts_with(header) && text.ends_with(ending)).then_some(());
        }
        let expected_nonce = nonce_hex(nonce);
        for (key, expected) in [
            ("transmeta_romctl", "1"),
            ("operation", "first-write"),
            (
                "flash_commands",
                "fixed-normal-sector-write-with-stock-rescue",
            ),
            ("flash_sector", "0x0c"),
            ("restore_value", "0x06"),
            ("identity_expected", "1"),
            ("initial_exact", "1"),
            ("writer_mode", mode.as_str()),
            ("writer_nonce", expected_nonce.as_str()),
            ("writer_slot", "trial"),
            ("baseline_bank3_bytes", "524288"),
            ("baseline_bank3_zero", "42512"),
            ("baseline_bank3_ff", "165295"),
            ("baseline_bank3_fnv1a", "15fd1be7"),
            ("baseline_bank3_first16", "ffffffffffffffffffffffffffffffff"),
            ("baseline_bank3_last16", "ea6a5500f0ffffffffffffffffffffff"),
            (
                "baseline_bank3_sha256",
                "c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce",
            ),
            ("baseline_bank3_exact", "1"),
            ("host_vendor", "0x1279"),
            ("host_device", "0x0395"),
            ("isa_vendor", "0x10b9"),
            ("isa_device", "0x1533"),
            ("pmu_vendor", "0x10b9"),
            ("pmu_device", "0x7101"),
            ("a1_initial", "06,06,06,06"),
            ("trial_watchdog", "02000085"),
            ("trial_watchdog_300s_exact", "1"),
            ("trial_watchdog_safe", "1"),
            ("write_authorization_exact", "0"),
            ("first_write_refused_before_bank_select", "1"),
            ("rom_window_writes", "0"),
            ("erase_commands", "0"),
            ("program_commands", "0"),
            ("a1_final", "06,06,06,06"),
            ("pci_config_data_writes", "0"),
            ("final_safe", "1"),
            ("confirmed", confirmation),
        ] {
            if fields.get(key).copied() != Some(expected) {
                return None;
            }
        }
        if fields.len() != 85 {
            return None;
        }
        for prefix in ["host", "isa", "pmu"] {
            for offset in (0..=0xf0).step_by(0x10) {
                let key = format!("{prefix}_{offset:02x}");
                let value = fields.get(key.as_str())?;
                if value.len() != 32
                    || !value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return None;
                }
            }
        }
        if !fields.get("host_00")?.starts_with("79129503")
            || !fields.get("isa_00")?.starts_with("b9103315")
            || !fields.get("pmu_00")?.starts_with("b9100171")
            || fields.get("host_a0")?.get(2..4) != Some("06")
            || fields.get("pmu_c0")?.get(24..32) != Some("85000002")
        {
            return None;
        }
        let header = "transmeta_romctl=1\noperation=first-write\n\
            flash_commands=fixed-normal-sector-write-with-stock-rescue\n\
            flash_sector=0x0c\nrestore_value=0x06\n";
        let ending = "\na1_final=06,06,06,06\npci_config_data_writes=0\n\
            final_safe=1\nconfirmed=0\n";
        return (text.starts_with(header) && text.ends_with(ending)).then_some(());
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
        ("trial_watchdog_safe", "1"),
        ("guardian_mode", mode.as_str()),
        ("guardian_nonce", expected_nonce.as_str()),
        ("rollback_bank0_repeat_equal", "1"),
        ("rollback_bank1_repeat_equal", "1"),
        ("rollback_bank2_repeat_equal", "1"),
        ("rollback_bank0_sha256", "e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a"),
        ("rollback_bank2_sha256", "d5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d"),
        ("rollback_bank1_outside_sha256", "51dd6081d45501580ea3644489af323e44557df2cbb72c36eb9f2fed219cbac6"),
        ("a1_final", "06,06,06,06"),
    ] {
        if fields.get(key).copied() != Some(expected) {
            return None;
        }
    }
    let get = |key: &str| fields.get(key).copied();
    let state = (
        get("rollback_action")?,
        get("rollback_live_sector_stock")?,
        get("rollback_live_sector_candidate")?,
        get("running_cms_recovery")?,
    );
    if mode == Mode::Qualify && state != ("none-stock", "1", "0", "0") {
        return None;
    }
    if mode == Mode::Qualify
        && (get("trial_watchdog") != Some("02000085")
            || get("trial_watchdog_300s_exact") != Some("1"))
    {
        return None;
    }
    if mode == Mode::Resident
        && slot == "trial"
        && (get("trial_watchdog") != Some("02000085")
            || get("trial_watchdog_300s_exact") != Some("1"))
    {
        return None;
    }
    match state {
        ("none-stock", "1", "0", "0")
            if get("rollback_erase_commands") == Some("0")
                && get("rollback_program_commands") == Some("0")
                && get("rollback_commands").is_none()
                && (mode != Mode::Qualify
                    || (get("flash_commands") == Some("0")
                        && get("rom_window_writes") == Some("0")
                        && get("erase_commands") == Some("0")
                        && get("program_commands") == Some("0"))) =>
        {
            Some(())
        }
        ("stock-restored", "0", "1", "0" | "1") | ("stock-restored", "0", "0", "1")
            if get("rollback_stock_exact") == Some("1")
                && get("rollback_stock_second_read_exact") == Some("1")
                && get("rollback_after_explicit_06_register_exact") == Some("1")
                && get("rollback_after_explicit_06_bios_exact") == Some("1")
                && get("rollback_commands") == Some("260216")
                && get("isa_47_readbacks") == Some("47,47,47,47")
                && get("isa_identity_expected") == Some("1")
                && get("flash_write_decode_exact") == Some("1")
                && get("protection_repeats_equal") == Some("1")
                && get("all_groups_unprotected") == Some("1")
                && get("normal_groups_3_4_unprotected") == Some("1")
                && get("flash_command_writes") == Some("24")
                && get("erase_commands") == Some("0")
                && get("program_commands") == Some("0")
                && get("protection_probe_supported") == Some("1")
                && get("pci_config_data_writes") == Some("26") =>
        {
            Some(())
        }
        _ => None,
    }
}

#[allow(dead_code)] // Only the producer constructs frames.
pub fn encode(mode: Mode, nonce: &Nonce, report: &[u8]) -> Option<Vec<u8>> {
    let length = HEADER.checked_add(report.len())?;
    if length > MAX_FRAME || !nonce.iter().any(|byte| *byte != 0) {
        return None;
    }
    success(mode, nonce, report)?;
    let mut frame = Vec::with_capacity(length);
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&(length as u32).to_le_bytes());
    frame.extend_from_slice(nonce);
    frame.extend_from_slice(&Sha256::digest(report));
    frame.extend_from_slice(report);
    Some(frame)
}

pub fn decode<'a>(mode: Mode, nonce: &Nonce, frame: &'a [u8]) -> Option<&'a [u8]> {
    if !(HEADER..=MAX_FRAME).contains(&frame.len())
        || !nonce.iter().any(|byte| *byte != 0)
        || frame[..4] != *MAGIC
        || frame[4..8] != (frame.len() as u32).to_le_bytes()
        || frame[8..24] != nonce[..]
    {
        return None;
    }
    let report = &frame[HEADER..];
    if frame[24..HEADER] != Sha256::digest(report)[..] {
        return None;
    }
    success(mode, nonce, report)?;
    Some(report)
}

/// Accept exactly one report and require the sender's end to be closed.
/// Oversized messages and messages carrying handles fail the first read.
pub fn receive(
    mode: Mode,
    nonce: &Nonce,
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
    decode(mode, nonce, &frame)?;
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use core::fmt::Write;
    use dross_abi::Error::{BufferTooSmall, PeerClosed, TimedOut};

    fn nonce() -> Nonce {
        *b"guardian-test-01"
    }

    fn report() -> String {
        alloc::format!(
            "transmeta_romctl=1\noperation=rollback-guard\nguardian_mode=resident\nguardian_nonce={}\nguardian_slot=boot\nidentity_expected=1\ninitial_exact=1\n\
            running_cms_banner_exact=1\nrunning_cms_recovery=0\nrollback_bios_exact=1\n\
            rollback_protected_ranges_exact=1\nrollback_recovery_sha256={STOCK_SHA256}\n\
            rollback_recovery_exact=1\ncandidate_sha256={CANDIDATE_SHA256}\ncandidate_derived_from_recovery=1\ncandidate_derived_changed_bytes=24\ncandidate_hash_exact=1\n\
            trial_watchdog=02000085\ntrial_watchdog_300s_exact=1\ntrial_watchdog_safe=1\n\
            rollback_bank0_repeat_equal=1\nrollback_bank1_repeat_equal=1\nrollback_bank2_repeat_equal=1\n\
            rollback_bank0_sha256=e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a\n\
            rollback_bank2_sha256=d5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d\n\
            rollback_bank1_outside_sha256=51dd6081d45501580ea3644489af323e44557df2cbb72c36eb9f2fed219cbac6\n\
            rollback_live_sector_stock=1\nrollback_live_sector_candidate=0\nrollback_action=none-stock\n\
            rollback_erase_commands=0\nrollback_program_commands=0\na1_final=06,06,06,06\nfinal_safe=1\nconfirmed=1\n",
            nonce_hex(&nonce())
        )
    }

    fn qualification_report() -> String {
        report()
            .replace("guardian_mode=resident", "guardian_mode=qualify")
            .replace("guardian_slot=boot", "guardian_slot=trial")
            .replace(
                "guardian_mode=qualify\n",
                "guardian_mode=qualify\nflash_commands=0\nrom_window_writes=0\nerase_commands=0\nprogram_commands=0\n",
            )
    }

    fn writer_report() -> String {
        let mut text = alloc::format!(
            "transmeta_romctl=1\noperation=first-write\n\
             flash_commands=fixed-normal-sector-write-with-stock-rescue\nflash_sector=0x0c\nrestore_value=0x06\n\
             writer_mode=writer-withheld\nwriter_nonce={}\nwriter_slot=trial\n\
             baseline_bank3_bytes=524288\nbaseline_bank3_zero=42512\nbaseline_bank3_ff=165295\n\
             baseline_bank3_fnv1a=15fd1be7\nbaseline_bank3_first16=ffffffffffffffffffffffffffffffff\n\
             baseline_bank3_last16=ea6a5500f0ffffffffffffffffffffff\n\
             baseline_bank3_sha256=c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce\n\
             baseline_bank3_exact=1\n",
            nonce_hex(&nonce())
        );
        for (prefix, vendor, device) in [
            ("host", "0x1279", "0x0395"),
            ("isa", "0x10b9", "0x1533"),
            ("pmu", "0x10b9", "0x7101"),
        ] {
            let _ = writeln!(text, "{prefix}_vendor={vendor}");
            let _ = writeln!(text, "{prefix}_device={device}");
            for offset in (0..=0xf0).step_by(0x10) {
                let value = match (prefix, offset) {
                    ("host", 0x00) => "79129503000000000000000000000000",
                    ("host", 0xa0) => "00060000000000000000000000000000",
                    ("isa", 0x00) => "b9103315000000000000000000000000",
                    ("pmu", 0x00) => "b9100171000000000000000000000000",
                    ("pmu", 0xc0) => "00000000000000000000000085000002",
                    _ => "00000000000000000000000000000000",
                };
                let _ = writeln!(text, "{prefix}_{offset:02x}={value}");
            }
        }
        text.push_str(
            "a1_initial=06,06,06,06\nidentity_expected=1\ninitial_exact=1\n\
             trial_watchdog=02000085\ntrial_watchdog_300s_exact=1\ntrial_watchdog_safe=1\n\
             baseline_bank3_sha256=c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce\n",
        );
        // The hash fields precede the watchdog in the real producer. Keep a
        // single instance when assembling this synthetic report.
        text = text.replacen(
            "baseline_bank3_sha256=c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce\nbaseline_bank3_exact=1\n",
            "",
            1,
        );
        text.push_str(
            "baseline_bank3_exact=1\nwrite_authorization_exact=0\n\
             first_write_refused_before_bank_select=1\nrom_window_writes=0\nerase_commands=0\nprogram_commands=0\n\
             a1_final=06,06,06,06\npci_config_data_writes=0\nfinal_safe=1\nconfirmed=0\n",
        );
        text
    }

    #[test]
    fn length_mode_nonce_and_every_byte_are_bound() {
        let text = report();
        let nonce = nonce();
        let other = *b"guardian-test-02";
        let mut frame = encode(Mode::Resident, &nonce, text.as_bytes()).unwrap();
        assert_eq!(
            decode(Mode::Resident, &nonce, &frame),
            Some(text.as_bytes())
        );
        assert!(encode(Mode::Resident, &[0; 16], text.as_bytes()).is_none());
        assert!(decode(Mode::Qualify, &nonce, &frame).is_none());
        assert!(decode(Mode::Resident, &other, &frame).is_none());
        for i in 0..frame.len() {
            assert!(decode(Mode::Resident, &nonce, &frame[..i]).is_none());
            frame[i] ^= 1;
            assert!(decode(Mode::Resident, &nonce, &frame).is_none());
            frame[i] ^= 1;
        }
        frame.push(0);
        assert!(decode(Mode::Resident, &nonce, &frame).is_none());
        let padded = text.replace(
            "a1_final=",
            &alloc::format!("padding={}\na1_final=", "x".repeat(MAX_FRAME)),
        );
        assert!(encode(Mode::Resident, &nonce, padded.as_bytes()).is_none());
    }

    #[test]
    fn withheld_writer_report_is_exact_and_rejects_write_evidence() {
        let text = writer_report();
        let frame = encode(Mode::WriterWithheld, &nonce(), text.as_bytes()).unwrap();
        assert_eq!(
            decode(Mode::WriterWithheld, &nonce(), &frame),
            Some(text.as_bytes())
        );
        for bad in [
            text.replace("write_authorization_exact=0", "write_authorization_exact=1"),
            text.replace("pci_config_data_writes=0", "pci_config_data_writes=1"),
            text.replace("program_commands=0", "program_commands=1"),
            text.replace("host_a0=0006", "host_a0=0002"),
            text.replace(
                "pmu_c0=00000000000000000000000085000002",
                "pmu_c0=00000000000000000000000080000000",
            ),
            text.replace(
                "confirmed=0\n",
                "first_write_programmed_bytes=24\nconfirmed=0\n",
            ),
        ] {
            assert!(encode(Mode::WriterWithheld, &nonce(), bad.as_bytes()).is_none());
        }
    }

    #[test]
    fn no_missing_extra_oversized_or_handle_bearing_message() {
        let nonce = nonce();
        let frame = encode(Mode::Resident, &nonce, report().as_bytes()).unwrap();
        let take = |first, next| {
            receive(Mode::Resident, &nonce, |buf| {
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
            ("guardian_slot=boot", "guardian_slot=unknown"),
        ] {
            assert!(
                encode(Mode::Resident, &nonce(), text.replace(from, to).as_bytes()).is_none(),
                "{to}"
            );
        }
    }

    #[test]
    fn a_partial_baseline_requires_recovery_and_two_stock_reads() {
        let restored = report()
            .replace("guardian_slot=boot", "guardian_slot=previous")
            .replace("rollback_live_sector_stock=1", "rollback_live_sector_stock=0")
            .replace("none-stock\nrollback_erase_commands=0\nrollback_program_commands=0",
                     "stock-restored\nrollback_commands=260216\nrollback_stock_exact=1\nrollback_stock_second_read_exact=1\n\
                      rollback_after_explicit_06_register_exact=1\nrollback_after_explicit_06_bios_exact=1\n\
                      isa_47_readbacks=47,47,47,47\nisa_identity_expected=1\nflash_write_decode_exact=1\n\
                      protection_repeats_equal=1\nall_groups_unprotected=1\nnormal_groups_3_4_unprotected=1\n\
                      flash_command_writes=24\nerase_commands=0\nprogram_commands=0\nprotection_probe_supported=1\n\
                      pci_config_data_writes=26");
        assert!(encode(Mode::Resident, &nonce(), restored.as_bytes()).is_none());
        for valid in [
            restored.replace("running_cms_recovery=0", "running_cms_recovery=1"),
            restored.replace(
                "rollback_live_sector_candidate=0",
                "rollback_live_sector_candidate=1",
            ),
        ] {
            assert!(encode(Mode::Resident, &nonce(), valid.as_bytes()).is_some());
            assert!(
                encode(
                    Mode::Qualify,
                    &nonce(),
                    valid
                        .replace("guardian_mode=resident", "guardian_mode=qualify")
                        .replace("guardian_slot=previous", "guardian_slot=trial")
                        .as_bytes()
                )
                .is_none()
            );
            let bad = valid.replace("second_read_exact=1", "second_read_exact=0");
            assert!(encode(Mode::Resident, &nonce(), bad.as_bytes()).is_none());
        }
        let qualification = qualification_report();
        assert!(encode(Mode::Qualify, &nonce(), qualification.as_bytes()).is_some());
        let stopped_trial = report()
            .replace("guardian_slot=boot", "guardian_slot=trial")
            .replace("trial_watchdog=02000085", "trial_watchdog=00000080")
            .replace("trial_watchdog_300s_exact=1", "trial_watchdog_300s_exact=0");
        assert!(encode(Mode::Resident, &nonce(), stopped_trial.as_bytes()).is_none());
        assert!(
            encode(
                Mode::Qualify,
                &nonce(),
                qualification
                    .replace("rom_window_writes=0", "rom_window_writes=1")
                    .as_bytes(),
            )
            .is_none()
        );
    }

    #[test]
    fn nonce_text_is_exact_and_nonzero() {
        let nonce = nonce();
        assert_eq!(parse_nonce(&nonce_hex(&nonce)), Some(nonce));
        for bad in [
            "",
            "00",
            "00000000000000000000000000000000",
            "ABCDEF0123456789abcdef0123456789",
            "+1+1+1+1+1+1+1+1+1+1+1+1+1+1+1+1",
            "gggggggggggggggggggggggggggggggg",
        ] {
            assert!(parse_nonce(bad).is_none());
        }
        assert_eq!(Mode::parse("qualify"), Some(Mode::Qualify));
        assert_eq!(Mode::parse("resident"), Some(Mode::Resident));
        assert_eq!(Mode::parse("Resident"), None);
    }
}
