//! Strictly read-only Apple PCIe inventory scopes. This does not attach a DART
//! stream, enable a clock, release reset, program an IRQ or grant DMA authority.
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;
pub mod layout;

pub fn resources(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let layout = match layout::inspect(tree) {
        Ok(v) => v,
        Err(layout::Error::NotJ413) => return,
        Err(error) => {
            crate::println!("apple-pcie: read-only inventory unavailable: {error:?}");
            return;
        }
    };
    for window in layout.windows {
        super::devices::delegate_mmio_window(window.base, layout::PAGE);
        handles.push(Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::Physical,
                base: window.base,
                size: layout::PAGE,
            })),
            rights::READ | rights::DUPLICATE | rights::TRANSFER,
        ));
        text.push_str(&format!(
            "@resource/apple-pcie-{}-ro\napple-pcie-{}-base {}\n",
            window.name, window.name, window.base
        ));
    }
    text.push_str(&format!("apple-pcie-inventory-version 1\napple-pcie-profile 33042\napple-pcie-power-domains {}\napple-pcie-pwren-binding {}\n",layout.power_domain_count,layout.pwren_binding as u8));
    crate::println!("apple-pcie: four read-only inventory pages; no IRQ, DMA, GPIO or PMGR grant");
}
