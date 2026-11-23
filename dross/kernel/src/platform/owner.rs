//! Explicit events for platform owners. The backend validates the exact
//! binding and performs its fixed transition.
use crate::{object::Entry, process::Process};
use dross_abi::Error;

#[derive(Clone, Copy)]
pub(crate) enum ProcessEvent {
    Dying,
    LastThreadExited,
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use super::*;
    use crate::{board::{audio_cutoff, sio_admac_deny}, object::Object, resource::Kind};

    type Close = fn(&Process, u32, &Entry) -> Result<(), Error>;

    struct Owner {
        watches: fn(&Object) -> bool,
        close: Close,
        process: fn(&Process, ProcessEvent),
    }

    const OWNERS: &[Owner] = &[
        Owner {
            watches: |o| matches!(o, Object::Resource(r) if r.kind == Kind::AudioCutoff),
            close: audio_cutoff::handle_closed,
            process: audio_cutoff::process_event,
        },
        Owner {
            watches: |o| matches!(o, Object::Channel(_))
                || matches!(o, Object::Resource(r) if r.kind == Kind::SioAdmacDeny),
            close: sio_admac_deny::handle_closed,
            process: sio_admac_deny::process_event,
        },
    ];

    pub(super) fn handle_closed(p: &Process, id: u32, entry: &Entry) -> Result<(), Error> {
        let mut result = Ok(());
        for owner in OWNERS {
            if (owner.watches)(&entry.object) {
                // A failed cutoff does not skip the remaining teardown.
                result = result.and((owner.close)(p, id, entry));
            }
        }
        result
    }

    pub(super) fn process_event(p: &Process, event: ProcessEvent) {
        for owner in OWNERS {
            (owner.process)(p, event);
        }
    }
}

/// Only an explicit close enters this path. Run it after slot removal but
/// before compaction, IPC cleanup, or dropping the removed entry.
pub(crate) fn handle_closed(p: &Process, id: u32, entry: &Entry) -> Result<(), Error> {
    #[cfg(target_arch = "aarch64")]
    return arm::handle_closed(p, id, entry);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = (p, id, entry); Ok(()) }
}

/// Called outside the task and handle locks, before teardown releases backing.
pub(crate) fn process_event(p: &Process, event: ProcessEvent) {
    #[cfg(target_arch = "aarch64")]
    arm::process_event(p, event);
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (p, event);
}
