//! Read-only sleep check, not boot-time IRQ assignment. pcid owns the registers and their
//! restoration. Snapshot the BIOS R0248E0 namespace's view while the devices are quiescent;
//! compare it again before reporting them usable with their retained bindings.
use acpi_runtime::{DENIED, Result, resources::Resource};
use alloc::vec::Vec;

pub fn snapshot(mut read: impl FnMut(&str) -> Result<(u64, Vec<Resource>)>) -> Result<u16> {
    let mut enabled = 0;
    for (n, name) in ["LNK1", "LNK2", "LNK3", "LNK4", "LNK5", "LNK6", "LNK7", "LNK8", "LNKU"]
        .iter()
        .enumerate()
    {
        let (sta, template) = read(name)?;
        match (sta, template.as_slice()) {
            (0x0b, [Resource::Irq { mask: 0x200, .. }]) => enabled |= 1 << n,
            (0x09, [Resource::Irq { mask: 0, .. }]) => {}
            _ => return Err(DENIED),
        }
    }
    // Both OHCI links must lead to IRQ9 before the EC can share the machine with them.
    if enabled & 0x110 == 0x110 { Ok(enabled) } else { Err(DENIED) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn irq(mask: u16) -> Vec<Resource> {
        vec![Resource::Irq { mask, flags: Some(0x18) }]
    }

    #[test]
    fn reports_the_exact_set_and_fails_closed_for_partial_aml_and_missing_usb_routes() {
        let links = |s: &str| {
            if matches!(s, "LNK4" | "LNK6") {
                Ok((9, irq(0)))
            } else {
                Ok((11, irq(1 << 9)))
            }
        };
        let first = snapshot(links);
        assert_eq!(first, Ok(0x1d7));
        assert_ne!(snapshot(|s| if s == "LNK6" { Ok((11, irq(1 << 9))) } else { links(s) }), first);
        for ohci in ["LNK5", "LNKU"] {
            assert_eq!(snapshot(|s| if s == ohci { Ok((9, irq(0))) } else { links(s) }), Err(DENIED));
        }
        for incorrect in [Ok((9, irq(1 << 9))), Ok((11, irq(1 << 10))), Ok((11, vec![])), Err(DENIED)] {
            assert_eq!(snapshot(|s| if s == "LNK1" { incorrect.clone() } else { links(s) }), Err(DENIED));
        }
    }
}
