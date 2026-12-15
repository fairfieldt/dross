//! Validate the single supported gate as a whole before starting its owner.
//! Guarded routes, including both ends of the trial channels, are ordered.
//! The runtime and build checker use the same small list of expected routes.
extern crate alloc;
use alloc::vec::Vec;

const ROUTES: &str = include_str!("../../../vaio/guardian.routes");

fn reserved(word: &str) -> bool {
    let source = word.split_once('=').map_or(word, |(source, _)| source);
    matches!(
        source.trim_start_matches(['@', '!', '+']),
        "cms-evidence"
            | "cms-saved"
            | "trialok"
            | "trialbooted"
            | "bootfiles"
            | "bootslots"
            | "fsready"
            | "resource/ioport"
            | "resource/physical"
            | "module/transmeta-romctl"
            | "module/transmeta-guard-save"
            | "module/boot-update"
            | "module/ali-watchdog"
    )
}

fn overlaps(line: &[&str]) -> bool {
    let (low, high) = match line.first() {
        Some(&"ioport") => (0xcf8, 0xd00),
        Some(&"physical") => (0xfff8_0000, 0x1_0000_0000),
        _ => return false,
    };
    let number = |s: &str| {
        s.strip_prefix("0x")
            .map_or_else(|| s.parse::<u64>(), |s| u64::from_str_radix(s, 16))
    };
    let [_, _, base, len] = line else { return true };
    let (Ok(base), Ok(len)) = (number(base), number(len)) else {
        return true;
    };
    len == 0
        || base
            .checked_add(len)
            .is_none_or(|end| base < high && end > low)
}

/// No gate in an ordinary boot. A saver in the bundle or either part of
/// the request in init.conf makes a missing/invalid route a fatal error.
pub fn guarded(all: &[Vec<&str>], has_saver: bool) -> Result<bool, ()> {
    if !has_saver
        && !all.iter().any(|line| {
            line.first().is_some_and(|w| w.starts_with("pre-pci"))
                || line
                    .iter()
                    .any(|w| matches!(*w, "%operation=rollback-guard" | "transmeta-guard-save"))
        })
    {
        return Ok(false);
    }
    if !has_saver {
        return Err(());
    }
    let mut expected = ROUTES.lines();
    let mut need_ack = false;
    for words in all {
        let w = words.as_slice();
        if w.is_empty() || overlaps(w) || w[0] == "include" {
            return Err(());
        }
        let program = w.get(1).and_then(|name| name.rsplit('/').next());
        let owner = matches!(
            program,
            Some(
                "oscar-windowd"
                    | "transmeta-romctl"
                    | "transmeta-guard-save"
                    | "ali-watchdog"
                    | "boot-update"
                    | "oscar-session"
                    | "fsd"
                    | "filedisk"
            )
        );
        if !need_ack
            && !owner
            && !w[0].starts_with("pre-pci")
            && !w.iter().any(|s| {
                reserved(s) || matches!(*s, "%operation=rollback-guard" | "/etc/booted-ok.sh")
            })
        {
            continue;
        }
        // Keep only the guarded connections of ordinary storage and session
        // owners, whose other arguments depend on this build.
        let partial = matches!(program, Some("filedisk" | "fsd" | "oscar-session"));
        let actual = w
            .iter()
            .enumerate()
            .filter(|(i, s)| !partial || *i < 2 || reserved(s))
            .map(|(_, s)| *s);
        if !actual.eq(expected.next().ok_or(())?.split_whitespace()) {
            return Err(());
        }
        need_ack = program == Some("transmeta-guard-save");
    }
    if expected.next().is_some() {
        return Err(());
    }
    Ok(true)
}

/// This acknowledgment is consumed after the successful saver exit.
/// Any second message (even empty) leaves the peer check false.
pub fn saved(buf: &[u8], got: Option<(usize, usize)>, peer_closed: bool) -> bool {
    peer_closed && got == Some((5, 0)) && buf.get(..5) == Some(b"saved")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(text: &str, has_saver: bool) -> Result<bool, ()> {
        guarded(
            &text
                .lines()
                .map(|line| line.split_whitespace().collect())
                .collect::<Vec<_>>(),
            has_saver,
        )
    }

    #[test]
    fn every_route_is_required_exactly_once() {
        assert_eq!(valid(ROUTES, true), Ok(true));
        assert_eq!(valid(ROUTES, false), Err(()));
        assert_eq!(
            valid("native transmeta-romctl %operation=probe", false),
            Ok(false)
        );
        assert_eq!(valid("", true), Err(()));
        for line in ROUTES.lines() {
            assert_eq!(
                valid(&ROUTES.replace(&format!("{line}\n"), ""), true),
                Err(()),
                "{line}"
            );
            assert_eq!(
                valid(&ROUTES.replace(line, &format!("{line}\n{line}")), true),
                Err(()),
                "{line}"
            );
        }
    }

    #[test]
    fn unrelated_grants_are_allowed_but_aliases_and_partial_overlap_fail() {
        for extra in [
            "service x @+cms-evidence=peek",
            "send trialok ok",
            "send cms-saved saved",
            "native x @!resource/ioport=raw",
            "ioport cfg 0xcf7 2",
            "ioport cfg 0xcff 1",
            "physical rom 0xfff7f000 8192",
            "physical rom 0xfffff000 4096",
            "include /disk/start",
            "native-check /disk/boot-update 0",
            "channel cms-saved 2",
        ] {
            assert_eq!(valid(&format!("{ROUTES}{extra}"), true), Err(()), "{extra}");
        }
        assert_eq!(
            valid(
                &format!("physical vbios 0xc0000 65536\nioport cmd 0x1f0 8\n{ROUTES}"),
                true
            ),
            Ok(true)
        );
    }

    #[test]
    fn exact_acknowledgment_only() {
        assert!(saved(b"saved", Some((5, 0)), true));
        for got in [None, Some((0, 0)), Some((4, 0)), Some((6, 0)), Some((5, 1))] {
            assert!(!saved(b"saved!", got, true));
        }
        assert!(!saved(b"saved", Some((5, 0)), false));
        assert!(!saved(b"SAVED", Some((5, 0)), true));
    }

    #[test]
    fn no_early_session_or_forged_ack() {
        for (old, new) in [
            ("require cms-saved", "wait cms-saved"),
            ("7361766564", "6f6b"),
            ("7361766564", "736176656400"),
            (
                "require cms-saved",
                "native oscar-session\nrequire cms-saved",
            ),
            (
                "%operation=rollback-guard",
                "%operation=rollback-guard @disk=block",
            ),
            ("%pci=none", "%pci=firmware"),
            ("@trialbooted=booted", ""),
            ("@trialok=watchdog", "@x=watchdog"),
        ] {
            assert_eq!(valid(&ROUTES.replace(old, new), true), Err(()), "{new}");
        }
    }
}
