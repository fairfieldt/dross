// SPDX-License-Identifier: GPL-2.0-or-later
//! J413 native bootstrap issues a low-check capability and one protected
//! speaker lease. The latter raises AP88 once for a bounded window, extended
//! only by feedback receipts; expiry, REVOKE or owner loss drive it low.
//! No reset ABI.
mod admission;
mod control;
mod core;
#[cfg(feature = "audio-cutoff-fixture")]
mod fixture;
mod gate;
mod low;
mod native;
#[cfg(feature="apple-urgent-low-qualification")]
pub(crate) mod urgent;
// Reuse the actual J413 audio/PMGR closure validation, never a looser new DT path.
use super::pmgr;
#[path = "../audio_inventory.rs"]
mod inventory;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use ::core::sync::atomic::{AtomicBool, Ordering};
use alloc::{string::String, sync::Arc, vec::Vec};
use control::{Controller, Mode};
use dross_abi::{Error, audio_cutoff as abi, rights};
use low::Low;
use native::Native;
static NATIVE: spin::Once<Controller<Native>> = spin::Once::new();
static MUTED: spin::Once<Controller<Native>> = spin::Once::new();
static ISSUED: AtomicBool = AtomicBool::new(false);
/// Both controllers act only on CPU0 inside their IRQ-masked Gates, so their
/// fixed AP88 read-modify-writes cannot interleave.
fn controllers() -> impl Iterator<Item = &'static Controller<Native>> {
    NATIVE.get().into_iter().chain(MUTED.get())
}
fn controller(scope: u64) -> Result<&'static Controller<Native>, Error> {
    match scope {
        abi::NATIVE_LOW_SCOPE => NATIVE.get(),
        abi::NATIVE_MUTED_INIT_SCOPE => MUTED.get(),
        _ => return Err(Error::AccessDenied),
    }
    .ok_or(Error::NotSupported)
}

pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    #[cfg(feature = "audio-cutoff-fixture")]
    {
        // The test binary cannot boot an Apple board. This is a board check,
        // not a user operand, runtime option or native profile bypass.
        assert!(
            !fdt.find_node("/").is_some_and(|n| n
                .compatible()
                .is_some_and(|c| c.all().any(|s| s.starts_with("apple,")))),
            "audio cutoff fixture is QEMU RAM only"
        );
        fixture::resources(fdt, text, handles);
        return;
    }
    #[cfg(not(feature = "audio-cutoff-fixture"))]
    {
        if inventory::validate(fdt).is_err() {
            return;
        }
        if [native::AP_PAGE, native::GPIO_PMGR_PAGE]
            .into_iter()
            .any(|p| crate::mem::overlaps_ram(p, 4096))
        {
            return;
        }
        if ISSUED.load(Ordering::Acquire) {
            return;
        }
        // Kernel-only mappings, never delegated by this capsule. Current
        // apple-pinctrl/PMGR whole-page owners remain trusted and can bypass us.
        let ap = crate::mem::map_mmio(native::AP_PAGE, 4096);
        let pmgr = crate::mem::map_mmio(native::GPIO_PMGR_PAGE, 4096);
        // No writes here. The live power/mux/output/lock/low check below is a
        // prerequisite, not a proof against the existing raw-page TCB owners.
        let mut io = unsafe { Native::from_admitted_views(ap, pmgr) };
        use self::core::Actuator;
        if io.read_latch() != Ok(false) {
            return;
        }
        if ISSUED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        NATIVE.call_once(|| {
            Controller::new(
                abi::NATIVE_LOW_SCOPE,
                abi::FLAG_LOW_ONLY
                    | abi::FLAG_GPIO_PMGR_RAW_PAGE_TCB
                    | abi::FLAG_NO_NATIVE_HIGH_PROFILE,
                Mode::Low(Low::new()),
                io,
            )
        });
        let (producer, consumer) = ChannelEnd::pair();
        let grant = Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::AudioCutoff,
                base: abi::NATIVE_LOW_SCOPE,
                size: 1,
            })),
            rights::READ | rights::WRITE | rights::TRANSFER,
        );
        producer
            .write(Message::new(
                b"profile j413-ap88-low-check-v1\n@cutoff-low\n".to_vec(),
                alloc::vec![grant],
            ))
            .unwrap_or_else(|_| panic!("cutoff low descriptor"));
        text.push_str("@hardware/apple-audio-cutoff-low-check\n");
        handles.push(Entry::with_rights(
            Object::Channel(consumer),
            rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE,
        ));
        // Same fixed pages and actuator, separate one-use lease and epoch.
        let io = unsafe { Native::from_admitted_views(ap, pmgr) };
        MUTED.call_once(|| {
            Controller::new(
                abi::NATIVE_MUTED_INIT_SCOPE,
                abi::FLAG_FEEDBACK_RENEW | abi::FLAG_GPIO_PMGR_RAW_PAGE_TCB,
                Mode::Protected(self::core::Core::new(
                    self::core::QualifiedLimits::j413_muted_init(),
                )),
                io,
            )
        });
        let (producer, consumer) = ChannelEnd::pair();
        let grant = Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::AudioCutoff,
                base: abi::NATIVE_MUTED_INIT_SCOPE,
                size: 1,
            })),
            // DUPLICATE lets init keep the capsule and give each run of a
            // restarted owner its own handle; only one lease is live at a time.
            rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE,
        );
        producer
            .write(Message::new(
                b"profile j413-ap88-muted-init-v1\n@cutoff\n".to_vec(),
                alloc::vec![grant],
            ))
            .unwrap_or_else(|_| panic!("cutoff muted-init descriptor"));
        text.push_str("@hardware/apple-audio-muted-init\n");
        handles.push(Entry::with_rights(
            Object::Channel(consumer),
            rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE,
        ));
    }
}
fn scope(p: &Arc<Process>, h: u32, need: u32) -> Result<u64, Error> {
    let table = p.handles.lock();
    let e = table.get(h)?;
    if e.rights & need != need {
        return Err(Error::AccessDenied);
    }
    let Object::Resource(r) = &e.object else {
        return Err(Error::WrongType);
    };
    r.audio_cutoff_scope()
}
pub(crate) fn home() -> Result<(), Error> {
    if crate::cpu::index() == 0 {
        Ok(())
    } else {
        Err(Error::AccessDenied)
    }
}
pub(crate) fn request(
    p: &Arc<Process>,
    h: u32,
    op: u64,
    epoch: u64,
    feedback: Option<abi::Feedback>,
) -> Result<u64, Error> {
    home()?;
    let s = scope(p, h, rights::WRITE)?;
    #[cfg(feature = "audio-cutoff-fixture")]
    if matches!(
        s,
        abi::FIXTURE_SCOPE | abi::FIXTURE_OWNER_SCOPE | abi::FIXTURE_CLOSE_SCOPE | abi::FIXTURE_EXIT_SCOPE
    ) {
        return fixture::request(p, h, op, epoch, feedback);
    }
    let controller = controller(s)?;
    #[cfg(feature="apple-urgent-low-qualification")]
    let trial = if op == abi::LOW_CHECK && epoch == 1 { Some(urgent::prepare()?) } else { None };
    let result = controller.request(p, h, op, epoch, feedback);
    #[cfg(feature="apple-urgent-low-qualification")]
    if let Some(trial) = trial {
        match result {
            Ok(due) => urgent::run(trial, epoch, due),
            Err(_) => urgent::failed(trial),
        }
    }
    result
}
pub(crate) fn query(p: &Arc<Process>, h: u32, epoch: u64) -> Result<abi::Snapshot, Error> {
    home()?;
    let s = scope(p, h, rights::READ)?;
    #[cfg(feature = "audio-cutoff-fixture")]
    if matches!(
        s,
        abi::FIXTURE_SCOPE | abi::FIXTURE_OWNER_SCOPE | abi::FIXTURE_CLOSE_SCOPE | abi::FIXTURE_EXIT_SCOPE
    ) {
        return fixture::query(p, h, epoch);
    }
    controller(s)?.query(p, h, epoch)
}
pub(crate) fn handle_closed(p: &Process, h: u32, e: &Entry) -> Result<(), Error> {
    for c in controllers() {
        c.handle_closed(p, h, e)?
    }
    #[cfg(feature = "audio-cutoff-fixture")]
    fixture::handle_closed(p, h, e)?;
    Ok(())
}
pub(crate) fn process_event(p: &Process, event: crate::platform::owner::ProcessEvent) {
    use crate::platform::owner::ProcessEvent;
    // A kill must cut off immediately. A voluntary last-thread exit reaches
    // the same transition before releasing the handle table.
    match event {
        ProcessEvent::Dying | ProcessEvent::LastThreadExited => {
            for c in controllers() {
                c.process_dying(p);
            }
            #[cfg(feature = "audio-cutoff-fixture")]
            fixture::process_dying(p);
        }
    }
}
/// Called immediately after generic_timer::fired, before timer/event/IPI work.
/// Its static lifetime and callback do not depend on any userspace Timer handle.
pub(crate) fn timer_irq(irq_entry_ns: u64) {
    if crate::cpu::index() != 0 {
        return;
    }
    for c in controllers() {
        c.timer(irq_entry_ns)
    }
    #[cfg(feature = "audio-cutoff-fixture")]
    fixture::timer_irq(irq_entry_ns);
}

/// Scope admission only; does not create a native high profile.
pub(crate) fn armed()->bool{controllers().any(|c|c.armed())}
pub(crate) fn service_pending(){
    if crate::cpu::index()!=0{return}
    for c in controllers(){c.service_pending()}
    #[cfg(feature="audio-cutoff-fixture")]
    fixture::service_pending();
}
