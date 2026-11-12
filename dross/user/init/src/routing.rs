//! Explicit one-time routing of init's bootstrap capabilities.
use dross_rt::{bootstrap::Bootstrap, owned::OwnedHandle};

/// Consume one unambiguous name before passing its raw handle to a child.
/// Remove every alias of the numeric slot: a successful send frees that slot
/// and a later allocation may reuse it for an unrelated object. Failed launches
/// do not restore routing aliases or permit another attempt.
pub fn take_bootstrap(boot: &mut Bootstrap, name: &str) -> Option<OwnedHandle> {
    let mut matches = boot.handles.iter().filter(|(key, _)| key == name);
    let handle = matches.next()?.1;
    if matches.next().is_some() {
        return None;
    }
    // main retains raw copies of these slots across launches. Refuse by slot,
    // including alternate bootstrap names, so those cached copies stay valid.
    if boot.handles.iter().any(|(key, raw)| {
        matches!(key.as_str(), "resource/system" | "resource/ioport") && *raw == handle
    }) {
        return None;
    }
    boot.handles.retain(|(_, raw)| *raw != handle);
    // SAFETY: removing every raw alias transfers the one responsibility for
    // this init-local slot. No allocation or syscall intervenes before adoption.
    Some(unsafe { OwnedHandle::from_raw(handle) })
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use alloc::vec;
    use dross_rt::Handle;

    #[test]
    fn one_transfer_removes_all_raw_aliases_before_slot_reuse() {
        let mut boot = Bootstrap {
            handles: vec![
                ("once".into(), Handle(8)),
                ("alias".into(), Handle(8)),
                ("kept".into(), Handle(9)),
            ],
            values: vec![("epoch".into(), "1".into())],
        };
        assert_eq!(
            take_bootstrap(&mut boot, "once").unwrap().into_raw(),
            Handle(8)
        );
        assert_eq!(boot.handle("once"), None);
        assert_eq!(boot.handle("alias"), None);
        assert!(take_bootstrap(&mut boot, "once").is_none());
        assert!(take_bootstrap(&mut boot, "alias").is_none());
        assert_eq!(boot.handle("kept"), Some(Handle(9)));
        assert_eq!(boot.value("epoch"), Some("1"));
    }

    #[test]
    fn ambiguous_or_missing_names_leave_bootstrap_unchanged() {
        let mut boot = Bootstrap {
            handles: vec![("same".into(), Handle(8)), ("same".into(), Handle(9))],
            values: vec![],
        };
        assert!(take_bootstrap(&mut boot, "same").is_none());
        assert!(take_bootstrap(&mut boot, "missing").is_none());
        assert_eq!(boot.handles.len(), 2);
    }

    #[test]
    fn pinned_infrastructure_slots_and_raw_aliases_are_never_consumed() {
        for pinned in ["resource/system", "resource/ioport"] {
            let mut boot = Bootstrap {
                handles: vec![
                    (pinned.into(), Handle(8)),
                    ("alias".into(), Handle(8)),
                    ("other".into(), Handle(9)),
                ],
                values: vec![],
            };
            assert!(take_bootstrap(&mut boot, pinned).is_none());
            assert!(take_bootstrap(&mut boot, "alias").is_none());
            assert_eq!(boot.handles.len(), 3);
            assert_eq!(boot.handle(pinned), Some(Handle(8)));
            assert_eq!(boot.handle("alias"), Some(Handle(8)));
            assert_eq!(
                take_bootstrap(&mut boot, "other").unwrap().into_raw(),
                Handle(9)
            );
            assert_eq!(boot.handles.len(), 2);
        }
    }
}
