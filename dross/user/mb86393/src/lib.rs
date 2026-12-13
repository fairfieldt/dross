//! The Sony VAIO PCG-C1MSX's built-in camera: Fujitsu's MB86393 MPEG-2 encoder (PCI 10cf:2011, subsystem
//! 104d:80ec; Sony calls it the "MPEG2 R-Engine"), whose embedded SPARC runs microcode the host loads, and the camera
//! module in front of it, which Sony's SPIC switches on (acpid's `camera` channel). The encoder also has a Philips
//! SAA7115 video decoder on its I2C bus for the port replicator's TV and S-Video inputs; the camera does not go through
//! it. vaio/CAMERA.md is the evidence for every register, packet and step here: what Sony's XP driver (SONYMCAP.sys
//! 2.1.9.4181) does, function by function.
//!
//! The library makes no system calls: the chip is reached through `chip::Bus`, the camera module through
//! `module::Spic`, so host tests run all of it against `model` (a simulated chip and firmware).
//! - `chip`: the two register spaces (the control registers in I/O BAR 0, the 1 MB window in memory BAR 1), the
//!   reset, the microcode's load and start, interrupts, the DMA engine.
//! - `mailbox`: the packets host and firmware exchange, and the commands built from them.
//! - `module`: the camera module's power and registers through the SPIC.
//! - `frame`: YUY2 as the chip sends it, to the camera service's NV12, as it arrives in DMA chunks.
//! - `capture`: a raw (uncompressed) capture session: the firmware's settings, its start and stop, and the DMA
//!   chunks it streams.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod capture;
pub mod chip;
pub mod frame;
pub mod mailbox;
pub mod module;
#[cfg(test)]
mod model;
#[cfg(test)]
mod tests;

pub const VENDOR: u16 = 0x10cf;
pub const DEVICE: u16 = 0x2011;
/// Configuration register 0x2c on the C1MSX (Sony 104d, device 80ec). XP's driver takes 0x80ec as a machine with the
/// camera, and 0x80fa as one without (its first input then is the tuner).
pub const SUBSYSTEM: u32 = 0x80ec_104d;

/// The microcode, `C:\WINDOWS\system32\drivers\SONYMCAP.DAT` as XP's driver 2.1.9.4181 installs it: Sony's, never in
/// Dross. Only this file is loaded: everything here was learnt from the driver that goes with it.
pub const MICROCODE_BYTES: usize = 171_392;
pub const MICROCODE_SHA256: [u8; 32] = [
    0x89, 0xef, 0x29, 0x9a, 0xc0, 0x39, 0xec, 0x0e, 0x14, 0x2b, 0x7e, 0x5e, 0x35, 0x6b, 0xa4, 0x2c, 0x52, 0x34, 0xb6,
    0xaa, 0x78, 0xad, 0x08, 0x02, 0x0e, 0x6e, 0x93, 0x1b, 0x7c, 0xef, 0xa3, 0xae,
];

/// Whether `bytes` is the microcode this driver knows. Its SHA-256, for the log when it isn't.
pub fn microcode_known(bytes: &[u8]) -> (bool, [u8; 32]) {
    use sha2::{Digest, Sha256};
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    (bytes.len() == MICROCODE_BYTES && digest == MICROCODE_SHA256, digest)
}

/// What went wrong, in a form a log line can say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The first word of the microcode didn't read back as "MB86" in five loads.
    NotLoaded { read: u32 },
    /// The firmware didn't write the complement of "MB86" within 10 s of its start.
    NotRunning { read: u32 },
    /// The command mailbox stayed busy (`BUSY`) for 3 s.
    MailboxBusy,
    /// No answer to a command within 1 s; `debug` is what the firmware had at 0x80500 (XP logs it then).
    NoAnswer { command: u8, debug: u32 },
    /// The firmware refused a command (answer 0xf2), with the error its body carries.
    Refused { command: u8, error: u16 },
    /// An answer that isn't what the command gets.
    Unexpected { command: u8, kind: u8 },
    /// A DMA transfer didn't finish in time.
    DmaTimeout,
    /// The DMA engine still read busy after its reset.
    DmaStuck,
    /// The SPIC never said the camera module was on.
    ModuleOff,
    /// acpid's `camera` channel didn't answer, or refused.
    Spic,
    /// The microcode isn't the one this driver knows.
    Microcode,
    /// No memory for DMA or frames.
    NoMemory,
    /// Init asked the driver to stop during a long wait.
    Stopped,
}
