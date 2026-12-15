#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;
pub mod acp_parent;
pub mod chipset;
pub mod apple;
pub mod ecam;
pub mod designware;
#[cfg(feature = "native")]
pub mod fu740;
/// The FU740 MSI receiver's setup, rollback and dispatch, apart from the syscalls (fu740.rs).
#[path = "fu740/receiver.rs"]
#[allow(dead_code)]
pub(crate) mod msi_receiver;
pub mod assign;
pub mod enumeration;
pub mod function;
pub mod interrupts;
/// A PC's BIOS-configured PCI, reached through I/O ports.
#[cfg(all(feature = "native", any(target_arch = "x86", target_arch = "x86_64")))]
pub mod pc;
/// What that host decides, apart from its ports and system calls (pc.rs).
#[path = "pc/rules.rs"]
#[allow(dead_code)]
pub(crate) mod pc_rules;
pub mod port;
pub mod power;
/// Pure MBM29F016A transaction model for the VAIO normal-CMS header sector. It has no hardware mapping or entry
/// point; the live writer remains absent while the command, polling, reset and verification rules are tested.
pub mod transmeta_flash;

#[cfg(target_os = "none")]
pub mod restart;

#[path = "../../../vaio/guardian_report.rs"]
pub mod guardian_report;

// init is a freestanding binary with `test = false`; include its pure VAIO
// route checker here so the ordinary host suite permanently exercises it.
#[cfg(test)]
#[path = "../../init/src/guardian_graph.rs"]
mod guardian_graph;
