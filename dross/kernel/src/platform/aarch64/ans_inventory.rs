//! Dormant ANS observation capsule producer; no caller until Root reviews activation.
#[path = "../../../../user/nvmed/src/ans/guard.rs"]
#[allow(dead_code)]
mod guard;
#[path = "../../../../user/nvmed/src/ans/layout.rs"]
#[allow(dead_code)]
mod layout;
#[path = "../../../../user/nvmed/src/ans/packet.rs"]
#[allow(dead_code)]
mod packet;
#[derive(Debug)]
pub(super) enum Error {
    Layout(layout::Error),
    Guard(guard::Error),
}
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
/// Returns only four READ physical pages after strict final-FDT qualification.
/// Caller must separately establish that passive accesses are safe in inherited power state.
/// No IRQ, mailbox, DMA, reset/power or writable resource is produced.
#[allow(dead_code)]
pub(super) fn resources(
    raw_fdt: &[u8],
    binding: guard::Binding,
    source: &mut impl guard::Source,
    text: &mut String,
    handles: &mut Vec<Entry>,
) -> Result<(), Error> {
    let q = packet::inspect(raw_fdt, binding).map_err(Error::Layout)?;
    let mut gate =
        guard::Gate::new(binding, crate::time::now_ns() / 1_000_000, 100).map_err(Error::Guard)?;
    // No production Source exists yet. Root must review a custodian that excludes
    // every PMGR/clock/reset/SART/NVMMU writer, including peer loss/owner exit.
    let mut pending = Vec::new();
    for _ in q.windows() {
        let observed = gate.fetch(source).map_err(Error::Guard)?;
        gate.check(observed, crate::time::now_ns() / 1_000_000)
            .map_err(Error::Guard)?;
    }
    let observed = gate.fetch(source).map_err(Error::Guard)?;
    gate.check(observed, crate::time::now_ns() / 1_000_000)
        .map_err(Error::Guard)?;
    for w in q.windows() {
        super::devices::delegate_mmio_window(w.base, layout::PAGE);
        pending.push(Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::Physical,
                base: w.base,
                size: layout::PAGE,
            })),
            dross_abi::rights::READ | dross_abi::rights::DUPLICATE | dross_abi::rights::TRANSFER,
        ));
        text.push_str(&format!("@resource/apple-ans-{}-ro\n", w.name));
    }
    text.push_str(&format!(
        "apple-ans-profile {}\napple-ans-version 2\n",
        layout::PROFILE
    ));
    text.push_str(&format!(
        "apple-ans-boot {}\napple-ans-custody {}\n",
        binding.boot, binding.custody
    ));
    for (i, word) in binding.fdt.into_iter().enumerate() {
        text.push_str(&format!("apple-ans-fdt{i} {word}\n"));
    }
    for (i, word) in binding.adt.into_iter().enumerate() {
        text.push_str(&format!("apple-ans-adt{i} {word}\n"));
    }
    handles.extend(pending);
    Ok(())
}
