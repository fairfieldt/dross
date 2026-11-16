//! Host-only source/layout comparison, including the actual production modules.
// no_std like pcid's own apple-pcie-link binary, so native.rs's `use super::*`
// reaches dross_rt's println! without colliding with std's prelude macro.
#![no_std]
extern crate alloc;
extern crate std;
use std::{println, vec::Vec};
#[path = "../../../../../kernel/src/platform/aarch64/pcie_inventory/layout.rs"]
pub mod old_layout;
mod pcie_inventory {
    pub use crate::old_layout as layout;
}
#[path = "../../../../../kernel/src/platform/aarch64/pcie_link_inventory.rs"]
mod inventory;
use pcid::apple::{
    self,
    link::{Action, Page},
};
#[cfg(test)]
#[path = "../../../src/apple/link/native.rs"]
#[allow(dead_code)]
mod native;
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(
        args.len(),
        2,
        "explicit actual and source-extended parser fixtures required"
    );
    for (path, modern) in args.iter().zip([false, true]) {
        let bytes = std::fs::read(path).unwrap();
        let tree = fdt::Fdt::new(&bytes).unwrap();
        let got = inventory::inspect(&tree).unwrap();
        assert_eq!(
            (got.power_domain_count, got.pwren_binding),
            if modern { (2, true) } else { (1, false) }
        );
        assert_eq!(inventory::PROFILE, apple::link::PROFILE);
        assert_eq!(inventory::PROFILE, "j413-pcie-cold-link-v6");
        assert_eq!(inventory::VERSION, apple::link::VERSION);
        assert_eq!(inventory::VERSION, 6);
        assert_eq!(
            got.windows.map(|w| (w.name, w.base, w.writable)),
            [
                ("port", 0x681000000, true),
                ("phy", 0x680084000, true),
                ("root", 0x690000000, true),
                ("wifi", 0x690100000, true),
                ("bluetooth", 0x690101000, false),
                ("bar0", 0x6c1000000, false),
            ]
        );
        // The kernel and pcid agree on every granted page.
        assert_eq!(
            got.windows.map(|w| (w.name, w.base, w.writable)),
            apple::link::WINDOWS.map(|w| (w.name, w.base, w.writable))
        );
        // The PHY page is the RC base plus the source's default PHY offset.
        assert_eq!(got.windows[1].name, "phy");
        assert_eq!(got.windows[1].base, apple::link::PHY_BASE);
        assert_eq!(
            inventory::RC_BASE + inventory::PHY0_OFFSET,
            apple::link::PHY_BASE
        );
        assert_eq!(inventory::PAGE, apple::link::PAGE_BYTES);
        for (node, name, at, value) in [
            ("/", "compatible", 8, b'5'),
            ("/soc/pcie@690000000", "reg", 28, 0x90),
            ("/soc/pcie@690000000", "reg", 29, 0x01),
            ("/soc/pcie@690000000", "reg-names", 7, b'X'),
            ("/soc/pcie@690000000/pci@0,0", "reset-gpios", 7, 167),
            ("/soc/pcie@690000000", "iommu-map-mask", 2, 0xfe),
        ] {
            let prop = tree.find_node(node).unwrap().property(name).unwrap();
            let index = prop.value.as_ptr() as usize - bytes.as_ptr() as usize + at;
            let mut invalid = bytes.clone();
            invalid[index] = value;
            assert!(
                inventory::inspect(&fdt::Fdt::new(&invalid).unwrap()).is_err(),
                "{node}:{name}[{at}]"
            );
        }
    }
    for old in [0, u32::MAX, 0xa55a0123] {
        for action in [
            Action::EnableAppClock,
            Action::AccessPhy,
            Action::RequestRef0,
            Action::RequestRef1,
            Action::FinishPhyAccess,
            Action::EnablePhyRef,
            Action::EnablePortRef,
            Action::ReleasePortReset,
            Action::AllowRefClockGating,
            Action::AllowAppClockGating,
            Action::StartLtssm,
        ] {
            let (page, offset) = action.register().location();
            println!(
                "{},{},{},{}",
                match page {
                    Page::Port => 0,
                    Page::Phy => 1,
                    Page::Root => 2,
                },
                offset,
                old,
                action.apply(old)
            );
        }
    }
    for action in [
        Action::EnableAppClock,
        Action::AccessPhy,
        Action::RequestRef0,
        Action::RequestRef1,
        Action::FinishPhyAccess,
        Action::EnablePhyRef,
        Action::EnablePortRef,
        Action::ReleasePortReset,
        Action::AllowRefClockGating,
        Action::AllowAppClockGating,
        Action::StartLtssm,
    ] {
        println!("mask,{}", action.stable_mask());
    }
    for before in [0, 0x01000000, 0xa5000000, 0xff000000] {
        let action = Action::NumberRootBus { before };
        assert!(action.before_allowed(before));
        let (page, offset) = action.register().location();
        assert_eq!(page, Page::Root);
        println!(
            "bus,2,{offset},{before},{},{}",
            action.apply(before),
            action.stable_mask()
        );
    }
    assert_eq!(apple::link::Register::MsiConfig.location().0, Page::Port);
    println!(
        "audit,{},{},{}",
        apple::link::Register::MsiConfig.location().1,
        apple::RID2SID,
        1u32 << 31
    );
    println!("phy,{}", apple::link::PHY_BASE);
    println!(
        "timing,{},{},{},{},{},{}",
        apple::link::ACK_NS,
        apple::link::READY_NS,
        apple::link::LINK_NS,
        apple::link::POLL_NS,
        apple::link::RESET_HOLD_NS,
        apple::link::CONFIG_WAIT_NS
    );
}
