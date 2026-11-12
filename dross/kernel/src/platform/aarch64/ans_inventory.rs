//! Dormant ANS observation capsule producer; no caller until Root reviews activation.
#[path = "../../../../user/nvmed/src/ans/layout.rs"]
#[allow(dead_code)]
mod layout;
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
/// Returns only five READ physical pages after strict final-FDT qualification.
/// Caller must separately establish that passive accesses are safe in inherited power state.
/// No IRQ, mailbox, DMA, reset/power or writable resource is produced.
#[allow(dead_code)]
pub(super) fn resources(
    tree: &fdt::Fdt<'_>,
    text: &mut String,
    handles: &mut Vec<Entry>,
) -> Result<(), layout::Error> {
    let q = layout::inspect(tree)?;
    for w in q.windows() {
        super::devices::delegate_mmio_window(w.base, layout::PAGE);
        handles.push(Entry::with_rights(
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
        "apple-ans-profile {}\napple-ans-version 1\n",
        layout::PROFILE
    ));
    Ok(())
}
