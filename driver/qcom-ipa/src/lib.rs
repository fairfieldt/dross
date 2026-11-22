//! SDM845 IPA v3.5.1 packet datapath for the OnePlus 6T, as userspace driver
//! code: GSI rings, IPA immediate commands, endpoint configuration, QMAP
//! framing and a bounded raw-IP link.
//!
//! The reference is Linux v6.12's `drivers/net/ipa` (GPL-2.0, the same licence
//! here). `SOURCE.json` pins the files this crate was written against and
//! `tools/check-source.py` parses them and fails if a register offset, field
//! mask, endpoint datum or QMAP constant disagrees with the code; no register
//! access here is guessed.
//!
//! What this crate is not: it is not the platform. Power, the IP0 clock and the
//! bus votes, PAS15 firmware load, the SMMU domain, SMEM/IMEM mappings and the
//! SMP2P entry belong to the kernel/platform owner (`dross/kernel`, the sibling
//! task). It is not the QMI handshake either: the modem service owns that and
//! speaks INIT_DRIVER itself (`driver/qcom-ipc/src/ipa.rs`). This crate's half
//! of that meeting is [`handshake`]: `IPA1` with the shared-memory base, then a
//! bounded wait for `UP01`.
//!
//! The driver's shape follows Linux's `ipa_probe`/`ipa_setup` order, so that a
//! failure names the same stage Linux would report:
//!
//! 1. GSI is up (`GSI_STATUS`), its rings and interrupts exist.
//! 2. IPA primitive configuration (backward compatibility, bus limits, the
//!    aggregation timer, idle indication).
//! 3. Shared memory: the hardware's base and size, the layout check, canaries.
//! 4. Endpoints: which ones the hardware has, then their register programming.
//! 5. Tables: hashed tuples cleared, resources assigned.
//! 6. The command channel starts, zeroing and initialising local memory and the
//!    route/filter tables through immediate commands.
//! 7. The exception endpoint starts and becomes the default route.
//! 8. Only then may the modem service be told `IPA1`; not one packet moves
//!    before its `UP01`.
//!
//! `shutdown` reverses 6-1 (channels stopped and deallocated, event rings
//! deallocated, canaries verified), so a rebuilt driver can take the same grants
//! and start again without a reboot, as the project's driver contract requires.

#![no_std]

#[cfg(any(test, feature = "fake"))]
extern crate alloc;

pub mod cmd;
pub mod dma;
pub mod driver;
pub mod endpoint;
pub mod gsi;
pub mod handshake;
pub mod hw;
pub mod ipa;
pub mod link;
pub mod mem;
pub mod qmap;
pub mod reg;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The hardware is not in the state this step requires.
    State,
    /// A bounded wait ran out.
    Timeout,
    /// A value does not fit the field or the window it must go into.
    Range,
    /// A buffer or message has the wrong length.
    Length,
    /// Bytes do not decode as the protocol says.
    Malformed,
    /// The DMA arena has no room left.
    NoMemory,
    /// The IPA's memory layout does not fit the space the hardware reports.
    Layout,
    /// An overflow canary changed: something wrote outside its region.
    Canary,
    /// The hardware or firmware is unusable and the driver has stopped.
    Hardware,
    /// The peer of the readiness channel did something the protocol forbids.
    Protocol,
    /// A completion did not name a transfer this driver posted: the device has
    /// been quarantined, because nothing after that can say which buffers the
    /// hardware still holds.
    Correlation,
}

pub type Result<T> = core::result::Result<T, Error>;
