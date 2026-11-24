//! Recognition of the serving owner whose whole-epoch stop is not implemented.
//! This classifies custody only; process exit is never a hardware-drain proof.

pub const RETAINED_AGX: &str = "apple-agxd";
/// The model server the Mac desktop starts from its data disk as a managed graphics owner (deck/build-desktop.py
/// trashcan_line, which deck/test_native_graphics_builder.py checks against this).
pub const MODEL_SERVER: &str = "/disk/trashcan/trashcan";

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
