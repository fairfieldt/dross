//! Validate the single supported gate as a whole before starting its owner.
//! Guarded routes, including both ends of the trial channels, are ordered.
//! The runtime and build checker use the same small list of expected routes.
extern crate alloc;
use super::guardian_report::Mode;
use alloc::vec::Vec;

const RESIDENT_ROUTES: &str = include_str!("../../../vaio/guardian.routes");
const QUALIFY_ROUTES: &str = include_str!("../../../vaio/guardian-qualify.routes");
const WRITER_WITHHELD_ROUTES: &str = include_str!("../../../vaio/writer-withheld.routes");
const WRITER_AUTHORIZED_ROUTES: &str = include_str!("../../../vaio/writer-authorized.routes");

fn reserved(word: &str) -> bool {
    let (source, destination) = word.split_once('=').map_or((word, ""), |pair| pair);
    let protected = |name: &str| {
        matches!(
            name.trim_start_matches(['@', '!', '+']),
            "cms-evidence"
                | "cms-saved"
                | "powerready"
                | "ata"
                | "disk"
                | "trialok"
                | "trialbooted"
                | "trialrestart"
                | "sessiondone"
                | "powersystem"
                | "bootfiles"
                | "bootslots"
                | "bootview"
                | "bootimage2"
                | "fsready"
                | "resource/ioport"
                | "resource/physical"
                | "resource/system"
                | "module/transmeta-romctl"
                | "module/transmeta-guard-save"
                | "module/boot-update"
                | "module/ali-watchdog"
        )
    };
    protected(source) || protected(destination)
}

fn guardian_value(program: Option<&str>, word: &str) -> bool {
    let key = word
        .strip_prefix('%')
        .and_then(|setting| setting.split_once('='))
        .map(|(key, _)| key);
    word == "/etc/booted-ok.sh"
        || matches!(
            (program, key),
            (Some("transmeta-romctl"), Some("operation" | "writer-mode"))
                | (Some("atad"), Some("writable"))
                | (
                    Some("filedisk"),
                    Some(
                        "file"
                            | "partition"
                            | "writable"
                            | "file2"
                            | "partition2"
                            | "writable2"
                            | "file4"
                            | "partition4"
                            | "window4"
                    )
                )
                | (Some("boot-image"), Some("slot"))
                | (Some("fsd"), Some("files-channel-root" | "writable"))
                | (Some("boot-update"), Some("command" | "slot"))
        )
}

fn guardian_destination(program: Option<&str>, word: &str) -> bool {
    let destination = word
        .trim_start_matches(['@', '!', '+'])
        .split_once('=')
        .map(|(_, destination)| destination);
    matches!(
        (program, destination),
        (
            Some("powerd"),
            Some("system-reset" | "system" | "session" | "ready" | "power-menu/boot-update")
        ) | (Some("atad"), Some("block"))
            | (Some("filedisk"), Some("block" | "disk" | "disk2" | "view4"))
            | (Some("boot-image"), Some("image" | "serve2"))
            | (Some("fsd"), Some("block" | "ready" | "files"))
            | (
                Some("transmeta-guard-save"),
                Some("evidence" | "files" | "done")
            )
            | (Some("ali-watchdog"), Some("trial"))
            | (
                Some("boot-update"),
                Some("block" | "files" | "watchdog" | "booted" | "restart" | "boot-image")
            )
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
pub fn guarded(all: &[Vec<&str>], has_saver: bool) -> Result<Option<Mode>, ()> {
    if !has_saver
        && !all.iter().any(|line| {
            line.first().is_some_and(|w| w.starts_with("pre-pci"))
                || line.iter().any(|w| {
                    matches!(
                        *w,
                        "%operation=rollback-guard"
                            | "%operation=first-write"
                            | "transmeta-guard-save"
                    )
                })
        })
    {
        return Ok(None);
    }
    if !has_saver {
        return Err(());
    }
    for (routes, mode) in [
        (RESIDENT_ROUTES, Mode::Resident),
        (QUALIFY_ROUTES, Mode::Qualify),
        (WRITER_WITHHELD_ROUTES, Mode::WriterWithheld),
        (WRITER_AUTHORIZED_ROUTES, Mode::WriterAuthorized),
    ] {
        if matches_routes(all, routes) {
            return Ok(Some(mode));
        }
    }
    Err(())
}

fn matches_routes(all: &[Vec<&str>], routes: &str) -> bool {
    let mut expected = routes.lines();
    let mut need_ack = false;
    for words in all {
        let w = words.as_slice();
        if w.is_empty() || overlaps(w) || w[0] == "include" {
            return false;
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
                    | "boot-image"
                    | "powerd"
                    | "atad"
                    | "oscar-session"
                    | "fsd"
                    | "filedisk"
            )
        );
        if !need_ack
            && !owner
            && !w[0].starts_with("pre-pci")
            && !matches!(w.first(), Some(&"sleep" | &"reboot" | &"poweroff"))
            && !(w.first() == Some(&"require") && w.get(1) == Some(&"sessiondone"))
            && !w.iter().any(|s| {
                reserved(s) || guardian_value(program, s) || guardian_destination(program, s)
            })
        {
            continue;
        }
        // Keep only the guarded connections of ordinary storage and session
        // owners, whose other arguments depend on this build.
        let partial = matches!(
            program,
            Some("powerd" | "atad" | "filedisk" | "boot-image" | "fsd" | "oscar-session")
        );
        let actual = w
            .iter()
            .enumerate()
            .filter(|(i, s)| {
                !partial
                    || *i < 2
                    || reserved(s)
                    || guardian_value(program, s)
                    || guardian_destination(program, s)
            })
            .map(|(_, s)| *s);
        let Some(expected) = expected.next() else {
            return false;
        };
        if !actual.eq(expected.split_whitespace()) {
            return false;
        }
        need_ack = program == Some("transmeta-guard-save");
    }
    expected.next().is_none()
}

/// This acknowledgment is consumed after the successful saver exit.
/// Any second message (even empty) leaves the peer check false.
pub fn saved(buf: &[u8], got: Option<(usize, usize)>, peer_closed: bool) -> bool {
    peer_closed && got == Some((5, 0)) && buf.get(..5) == Some(b"saved")
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn valid(text: &str, has_saver: bool) -> Result<Option<Mode>, ()> {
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
        for (routes, expected) in [
            (RESIDENT_ROUTES, Mode::Resident),
            (QUALIFY_ROUTES, Mode::Qualify),
            (WRITER_WITHHELD_ROUTES, Mode::WriterWithheld),
            (WRITER_AUTHORIZED_ROUTES, Mode::WriterAuthorized),
        ] {
            assert_eq!(valid(routes, true), Ok(Some(expected)));
            assert_eq!(valid(routes, false), Err(()));
        }
        assert_eq!(
            valid("native transmeta-romctl %operation=probe", false),
            Ok(None)
        );
        assert_eq!(valid("", true), Err(()));
        for routes in [RESIDENT_ROUTES, QUALIFY_ROUTES, WRITER_WITHHELD_ROUTES, WRITER_AUTHORIZED_ROUTES] {
            for line in routes.lines() {
                assert_eq!(
                    valid(&routes.replace(&format!("{line}\n"), ""), true),
                    Err(()),
                    "{line}"
                );
                assert_eq!(
                    valid(&routes.replace(line, &format!("{line}\n{line}")), true),
                    Err(()),
                    "{line}"
                );
            }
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
            for routes in [RESIDENT_ROUTES, QUALIFY_ROUTES, WRITER_WITHHELD_ROUTES, WRITER_AUTHORIZED_ROUTES] {
                assert_eq!(valid(&format!("{routes}{extra}"), true), Err(()), "{extra}");
            }
        }
        assert_eq!(
            valid(
                &format!("physical vbios 0xc0000 65536\nioport cmd 0x1f0 8\n{RESIDENT_ROUTES}"),
                true
            ),
            Ok(Some(Mode::Resident))
        );
    }

    #[test]
    fn conflicting_settings_and_destination_aliases_are_not_filtered_out() {
        for routes in [RESIDENT_ROUTES, QUALIFY_ROUTES, WRITER_WITHHELD_ROUTES, WRITER_AUTHORIZED_ROUTES] {
            for (anchor, extra) in [
                ("%file=/dross/data.img", "%file=/wrong.img "),
                ("%file2=/dross/boot.img", "%file2=/wrong.img "),
                ("%writable=1", "%writable=0 "),
                ("%slot=$dross-boot-slot", "%slot=boot "),
                ("%files-channel-root=/", "%files-channel-root=/wrong "),
                ("@bootslots=disk2", "@other=bootslots "),
                ("@bootslots=disk2", "@+seat=disk2 "),
                ("@disk=block", "@+seat=block "),
                ("@bootfiles=files", "@+seat=files "),
                ("@bootimage2=serve2", "@+seat=serve2 "),
            ] {
                assert_eq!(
                    valid(&routes.replace(anchor, &format!("{extra}{anchor}")), true),
                    Err(()),
                    "{extra}{anchor}"
                );
            }
        }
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
            ("require sessiondone 90000000 646f6e65", "sleep 90000000"),
            ("reboot powersystem", "poweroff powersystem"),
        ] {
            assert_eq!(
                valid(&RESIDENT_ROUTES.replace(old, new), true),
                Err(()),
                "{new}"
            );
        }
    }

    #[test]
    fn resident_and_qualification_routes_cannot_be_mixed() {
        assert_eq!(
            valid(
                &RESIDENT_ROUTES
                    .replace("service boot-update", "sleep 600000\nservice boot-update"),
                true,
            ),
            Err(())
        );
        assert_eq!(
            valid(
                &QUALIFY_ROUTES.replace("sleep 120000", "send trialbooted ok\nsleep 120000"),
                true,
            ),
            Err(())
        );
    }
}
