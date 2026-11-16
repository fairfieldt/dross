//! SDM845 MSS startup; no register mapping, SMC or reset happens in this crate.
//! Linux v6.12 qcom_q6v5_mss.c and matching OnePlus R11 PIL; see UPSTREAM.json.
#![no_std]
extern crate alloc;
pub mod assign;
pub mod firmware;
pub mod reset;
// The modem's SMP2P edge is qcom-ipc's; the paths stay for the startup code and its users.
pub use qcom_ipc::{smp2p, smp2p_volatile};
pub mod startup;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Range,
    Format,
    Overflow,
    State,
    Epoch,
    Deadline,
    Remote(i32),
    Backend,
    Uncertain,
}
pub type Result<T> = core::result::Result<T, Error>;
impl From<qcom_ipc::smp2p::Error> for Error {
    fn from(e: qcom_ipc::smp2p::Error) -> Self {
        use qcom_ipc::smp2p::Error as S;
        match e {
            S::Range => Self::Range,
            S::Format => Self::Format,
            S::Epoch => Self::Epoch,
            S::State => Self::State,
            S::Uncertain => Self::Uncertain,
        }
    }
}
pub const MBA_BASE: u64 = 0x9660_0000;
pub const MBA_BYTES: u64 = 0x20_0000;
pub const MPSS_BASE: u64 = 0x8e00_0000;
pub const MPSS_BYTES: u64 = 0x780_0000;
pub const QDSP_BASE: u64 = 0x0408_0000;
pub const RMB_BASE: u64 = 0x0418_0000;
pub const RESTART_BASE: u64 = 0x0c2b_0000;
pub const PDC_BASE: u64 = 0x0b2e_0100;
/// Actual merged OxygenOS FDT; generic OnePlus source says bit8 instead.
pub const STOCK_PDC_BIT: u32 = 9;
pub const WATCHDOG_INTID: u32 = 266 + 32;
pub const SMP2P_INTID: u32 = 451 + 32;
pub const PROXY_CLOCKS: [&str; 2] = ["xo", "prng"];
pub const RESET_CLOCKS: [&str; 2] = ["iface", "snoc_axi"];
pub const ACTIVE_CLOCKS: [&str; 4] = ["bus", "mem", "gpll0_mss", "mnoc_axi"];
pub const PROXY_DOMAINS: [&str; 3] = ["cx", "mx", "mss"];
#[cfg(test)]
mod tests;

pub mod bundle;
pub mod qmp;
#[cfg(test)]
mod qmp_tests;

pub mod immutable;
pub mod seal;
