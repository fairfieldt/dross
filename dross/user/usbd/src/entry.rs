//! usbd's engine, by the class of the controller it is given (`%controller=BDF`) or finds: xHCI (0c0330) in
//! `driver`, OHCI (0c0310) in `ohci`. Without `%controller` an xHCI is taken first, as before there was a choice.
use dross_rt::{Handle, bootstrap::Bootstrap, pci::Pci};

pub fn run(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    let pci = Pci::new(b.handle("pci").expect("pci"));
    match crate::ohci::choose(&b, &pci) {
        Some(info) => crate::ohci::run(b, pci, info),
        None => crate::driver::run_bootstrap(b),
    }
}
