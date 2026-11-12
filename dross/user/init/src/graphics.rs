//! Recognition of the serving owner whose whole-epoch stop is not implemented.
//! This classifies custody only; process exit is never a hardware-drain proof.

pub const RETAINED_AGX: &str = "apple-agxd";

fn is_agx(program: &str) -> bool {
    program.rsplit('/').next() == Some(RETAINED_AGX)
}

/// Called with the actual resolved Args immediately before native launch. Any
/// explicit serve mode retains custody, including ambiguous duplicate modes.
/// No prior NATIVE_GRAPHICS flag or caller-supplied control can bypass this.
pub fn resolved_agx_serve<'a>(
    program: &str,
    values: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> bool {
    is_agx(program)
        && values
            .into_iter()
            .any(|(name, value)| name == "mode" && value == "serve")
}

/// Discover direct native/native-check serve lines before unixd receives its
/// shutdown bridge. Launch-time recognition above remains authoritative for
/// included configurations and resolved Args, independent of this early scan.
pub fn configured_agx_serve<'a>(words: &[&str], resolve: impl Fn(&str) -> Option<&'a str>) -> bool {
    matches!(words.first().copied(), Some("native" | "native-check"))
        && words.get(1).is_some_and(|program| is_agx(program))
        && words.iter().any(|word| {
            word.strip_prefix("%mode=").is_some_and(|value| {
                value
                    .strip_prefix('$')
                    .map_or(value == "serve", |key| resolve(key) == Some("serve"))
            })
        })
}

/// Software phase only: every outcome retains the static firmware epoch.
/// There deliberately is no success variant or process-exit input.
#[derive(Debug, PartialEq, Eq)]
pub enum AgxStopRefusal {
    RealmsPending,
    StaticGraphRetained,
    Unverified,
}

/// One nonblocking send and one receive with a fixed 100 ms deadline. Invalid,
/// stale, late, disconnected and backpressured exchanges do not renew it.
/// The exchange adapter must honor the absolute receive deadline.
pub fn request_agx_stop(
    epoch: u64,
    now: u64,
    exchange: impl FnOnce(&[u8; 16], &mut [u8; 16], u64) -> Option<(usize, usize)>,
    clock: impl FnOnce() -> u64,
) -> AgxStopRefusal {
    if epoch == 0 {
        return AgxStopRefusal::Unverified;
    }
    let until = now.saturating_add(100_000_000);
    let mut request = [0; 16];
    request[..8].copy_from_slice(b"AGXSTOP1");
    request[8..].copy_from_slice(&epoch.to_le_bytes());
    let mut reply = [0; 16];
    if exchange(&request, &mut reply, until) != Some((16, 0))
        || clock() >= until
        || u64::from_le_bytes(reply[..8].try_into().unwrap()) != epoch
    {
        return AgxStopRefusal::Unverified;
    }
    match i64::from_le_bytes(reply[8..].try_into().unwrap()) {
        -16 => AgxStopRefusal::RealmsPending,
        -95 => AgxStopRefusal::StaticGraphRetained,
        _ => AgxStopRefusal::Unverified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_mode_and_basename_retain_native_or_checked_owner() {
        for program in ["apple-agxd", "alias/apple-agxd", "/disk/bin/apple-agxd"] {
            assert!(resolved_agx_serve(program, [("mode", "serve")]));
            assert!(resolved_agx_serve(
                program,
                [("mode", "memory-check"), ("mode", "serve")]
            ));
            assert!(resolved_agx_serve(
                program,
                [("mode", "serve"), ("mode", "memory-check")]
            ));
        }
    }

    #[test]
    fn probes_other_programs_and_positional_serve_are_not_owner_admission() {
        for values in [
            &[][..],
            &[("mode", "memory-check")][..],
            &[("arg", "serve")][..],
        ] {
            assert!(!resolved_agx_serve("apple-agxd", values.iter().copied()));
        }
        for program in ["worker", "apple-agxd-helper", "/disk/apple-agxd/"] {
            assert!(!resolved_agx_serve(program, [("mode", "serve")]));
        }
    }

    #[test]
    fn early_scan_covers_native_check_and_bootstrap_substitution() {
        for command in ["native", "native-check"] {
            let direct = [command, "/disk/bin/apple-agxd", "0", "%mode=serve"];
            assert!(configured_agx_serve(&direct, |_| None));
            let resolved = [command, "apple-agxd", "0", "%mode=$gpu-mode"];
            assert!(configured_agx_serve(&resolved, |key| {
                (key == "gpu-mode").then_some("serve")
            }));
            assert!(!configured_agx_serve(&resolved, |_| None));
            assert!(!configured_agx_serve(&resolved, |_| Some("memory-check")));
        }
    }

    #[test]
    fn early_scan_requires_exact_native_program_and_mode_key() {
        for words in [
            ["start", "apple-agxd", "%mode=serve"],
            ["check", "apple-agxd", "%mode=serve"],
            ["native", "apple-agxd-helper", "%mode=serve"],
            ["native", "apple-agxd", "%arg=serve"],
            ["native", "apple-agxd", "%mode=memory-check"],
            ["native", "apple-agxd", "%modex=serve"],
        ] {
            assert!(!configured_agx_serve(&words, |_| None));
        }
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    #[test]
    fn matching_responses_are_only_refusals() {
        for (status, expected) in [
            (-16i64, AgxStopRefusal::RealmsPending),
            (-95, AgxStopRefusal::StaticGraphRetained),
            (0, AgxStopRefusal::Unverified),
            (42, AgxStopRefusal::Unverified),
        ] {
            let result = request_agx_stop(
                7,
                9,
                |request, reply, until| {
                    assert_eq!(&request[..8], b"AGXSTOP1");
                    assert_eq!(&request[8..], &7u64.to_le_bytes());
                    assert_eq!(until, 100_000_009);
                    reply[..8].copy_from_slice(&7u64.to_le_bytes());
                    reply[8..].copy_from_slice(&status.to_le_bytes());
                    Some((16, 0))
                },
                || 10,
            );
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn wrong_stale_late_malformed_dead_or_silent_owner_never_proves_stop() {
        for (epoch, time, shape) in [
            (6, 10, Some((16, 0))),
            (8, 10, Some((16, 0))),
            (7, 100_000_009, Some((16, 0))),
            (7, 100_000_010, Some((16, 0))),
            (7, 10, Some((15, 0))),
            (7, 10, Some((16, 1))),
            (7, 10, None),
            (7, 100_000_009, None),
        ] {
            let mut calls = 0;
            let result = request_agx_stop(
                7,
                9,
                |_, reply, until| {
                    calls += 1;
                    assert_eq!(until, 100_000_009);
                    reply[..8].copy_from_slice(&u64::to_le_bytes(epoch));
                    reply[8..].copy_from_slice(&(-95i64).to_le_bytes());
                    shape
                },
                || time,
            );
            assert_eq!(calls, 1, "no unbounded retry or deadline renewal");
            assert_eq!(result, AgxStopRefusal::Unverified);
        }
        assert_eq!(
            request_agx_stop(0, 0, |_, _, _| panic!(), || panic!()),
            AgxStopRefusal::Unverified
        );
    }
}
