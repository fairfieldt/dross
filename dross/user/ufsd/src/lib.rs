//! A UFS storage driver: UFSHCI, UTP transfer requests and SCSI over them, serving the block protocol of
//! user/fsd/README.md from one named GPT partition and nothing else. `safety` holds what keeps a phone's firmware out
//! of reach. Everything except `native` and the binary runs on a host against the fake controller in `fake`.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

use alloc::string::String;

pub mod block;
pub mod gpt;
pub mod gpt_survey;
pub mod modem_fat;
pub mod hci;
pub mod qcom;
pub mod probe;
pub mod phone_block;
pub mod safety;
pub mod slot_mark;
pub mod scsi;
pub mod service;
pub mod ufs;
pub mod upiu;

#[cfg(any(test, all(feature = "native", target_arch = "aarch64")))]
mod cache;

#[cfg(feature = "native")]
pub mod native;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod inventory;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod rfsa;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod modem_load;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub mod phone;
#[cfg(feature = "native")]
pub mod client;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A bounded wait ran out.
    Timeout,
    /// An earlier failure may have left the controller owning DMA memory, so nothing more is sent.
    Poisoned,
    /// The controller or link reported something fatal: these interrupt status bits.
    Fatal(u32),
    /// A UIC command failed with this result code.
    Uic(u8),
    /// The link came up with no device on it.
    NoDevice,
    /// The controller isn't in a state to be inherited.
    NotRunning,
    /// The controller finished a request with this overall command status.
    Ocs(u8),
    /// The device's response code for a command with GOOD status.
    Response(u8),
    /// A SCSI status other than GOOD or CHECK CONDITION.
    Status(u8),
    /// CHECK CONDITION.
    Sense(scsi::Sense),
    /// A query failed with this response code.
    Query(u8),
    /// A response or descriptor that doesn't parse.
    Malformed,
    /// Fewer or more bytes moved than were asked for.
    Residual,
    /// The DMA memory given to the driver can't be used: too small, misaligned or out of the controller's reach.
    BadMemory,
    /// The block range is outside the view.
    OutOfRange,
    ReadOnly,
    /// The safety layer won't do this.
    Refused(Refusal),
}

/// Why the safety layer stopped something. It never falls back to something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `lun` or `partition` is missing: there is no default.
    NotConfigured,
    /// A bootstrap value doesn't parse.
    BadValue(&'static str),
    /// The LUN isn't an ordinary logical unit the device reports.
    NoSuchLun,
    /// The unit descriptor marks this LUN as a boot LUN.
    BootLun(u8),
    /// The logical unit is disabled.
    LunDisabled,
    /// Writes were asked for on a write-protected logical unit.
    LunWriteProtected,
    /// The logical unit isn't a direct-access block device.
    NotDisk,
    /// The device's two statements of this logical unit's size disagree, or it's a size this driver can't address.
    Geometry,
    /// The LUN holds this partition, so nothing on it may be served.
    FirmwareOnLun(String),
    /// This partition may never be served.
    ForbiddenPartition(String),
    /// Only `userdata` may be served writable.
    NotWritable(String),
    /// The GPT doesn't name this partition.
    NotInGpt(String),
    /// The GPT names this partition more than once.
    AmbiguousName(String),
    /// The GPT isn't sound, so nothing it says about bounds can be believed.
    BadGpt(gpt::GptError),
    /// `block-start` and `block-count` don't lie within the partition.
    BadRange,
    /// A command the driver has no business sending, or one outside the view.
    Gate,
}

pub type Result<T> = core::result::Result<T, Error>;
