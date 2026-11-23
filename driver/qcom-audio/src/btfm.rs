// SPDX-License-Identifier: GPL-2.0-only
//! The Bluetooth chip's side of the headset capture: the WCN3990's SCO TX port, programmed over
//! SLIMbus exactly as the stock driver programs it.
//!
//! The stock kernel's `btfmslim` driver (OnePlus `android_kernel_oneplus_sdm845` commit
//! `1f584f0fefc7a67853f95b00880847a0d4302d1c`) has the Bluetooth chip's SLIMbus port table and the
//! register sequence that turns its SCO TX port on. The port this phone's route uses is
//!
//! ```text
//! drivers/bluetooth/btfm_slim_wcn3990.c:31-32   .id = BTFM_BT_SCO_SLIM_TX, .name = "SCO_Tx",
//!                                               .port = CHRK_SB_PGD_PORT_TX_SCO
//! drivers/bluetooth/btfm_slim_wcn3990.h:78      #define CHRK_SB_PGD_PORT_TX_SCO  0
//! ```
//!
//! and `btfm_slim_wcn3990.c:158-215` (`btfm_slim_chrk_enable_port`, the TX half) writes, for
//! `port = 0`, in this order:
//!
//! ```text
//! 0x100 = 0x01   CHRK_SB_PGD_TX_PORTn_MULTI_CHNL_0(0)   (0x100 + 4n)  "SCO Tx" multichannel bit
//! 0x1F0 = 0x03   CHRK_SB_PGD_PORT_TX_OR_UR_CFGN(0)      (0x1F0 + n)   overrun|underrun recovery
//! 0x050 = 0x03   CHRK_SB_PGD_PORT_TX_CFGN(0)            (0x050 + n)   enable | watermark L1
//! ```
//!
//! and, to turn it off, `0x050 = 0x00` (`CHRK_SB_PGD_PORT_DISABLE`). Each is a one-byte register
//! write (`btfm_slim_write(btfmslim, reg, 1, &val, IFD)`), and nothing else: the chip's port is
//! enabled before the AFE port starts and disabled after it stops, so no PCM is produced into a port
//! nobody reads and none is left enabled after the window ends.
//!
//! The "PGD" in those register names is the hardware block, not the access path. `btfm_slim.c:30-58`
//! writes through `slim_change_val_element(pgd ? btfmslim->slim_pgd : &btfmslim->slim_ifd, ...)`
//! with `msg.start_offset = SLIM_SLAVE_REG_OFFSET + reg`, and the WCN3990's port driver passes
//! `IFD` — the interface device — so these are PGD register offsets written in the interface
//! device's window, with `WCN3990_SLIM_REG_OFFSET` = `0x800` added (`btfm_slim_wcn3990.h:137-141`).
//! [`Write`] therefore names the device and the final offset the bus carries.
//!
//! The bus itself is not here. [`Port`] is the one write the SLIMbus driver provides; this module
//! only says what to write, in which order, and refuses to continue after a failed write.

use crate::Result;

/// `CHRK_SB_PGD_PORT_TX_SCO`: the WCN3990's SCO TX port number (`btfm_slim_wcn3990.h:78`).
pub const PORT_TX_SCO: u8 = 0;
/// `CHRK_SB_PGD_TX_PORTn_MULTI_CHNL_0(n)` = `0x100 + 4n` (`btfm_slim_wcn3990.h:57`).
pub const fn multi_channel(port: u8) -> u16 {
    0x0100 + 4 * port as u16
}
/// `CHRK_SB_PGD_PORT_TX_OR_UR_CFGN(n)` = `0x1F0 + n` (`btfm_slim_wcn3990.h:61`).
pub const fn over_under_run(port: u8) -> u16 {
    0x01f0 + port as u16
}
/// `CHRK_SB_PGD_PORT_TX_CFGN(n)` = `0x050 + n` (`btfm_slim_wcn3990.h:52`).
pub const fn port_config(port: u8) -> u16 {
    0x0050 + port as u16
}
/// `CHRK_ENABLE_OVERRUN_AUTO_RECOVERY | CHRK_ENABLE_UNDERRUN_AUTO_RECOVERY` (`:64-65`).
pub const AUTO_RECOVERY: u8 = (1 << 1) | (1 << 0);
/// `CHRK_SB_PGD_PORT_ENABLE | CHRK_SB_PGD_PORT_WM_L1` (`:66-68`): the SCO TX port's enable value.
pub const ENABLE_SCO_TX: u8 = (1 << 0) | (1 << 1);
/// `CHRK_SB_PGD_PORT_DISABLE` (`:67`).
pub const DISABLE: u8 = 0;

/// `WCN3990_SLIM_REG_OFFSET` (`btfm_slim_wcn3990.h:137`): added to every register offset by the
/// writer, because the interface device's window starts there.
pub const SLIM_SLAVE_REG_OFFSET: u16 = 0x0800;

/// Which SLIMbus device a register write goes to (`btfm_slim.h:34-35`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Device {
    /// `IFD` = 0: the interface device, whose window reaches the ported blocks.
    Interface,
    /// `PGD` = 1: the ported generic device itself.
    Page,
}

/// One register write: one byte, to one register of one device, with the base offset applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Write {
    pub device: Device,
    pub offset: u16,
    pub value: u8,
}

const fn interface(register: u16, value: u8) -> Write {
    Write { device: Device::Interface, offset: SLIM_SLAVE_REG_OFFSET + register, value }
}

/// The WCN3990's SCO TX port, in the order the stock driver writes it.
pub const SCO_TX_ENABLE: [Write; 3] = [
    interface(multi_channel(PORT_TX_SCO), 1 << PORT_TX_SCO),
    interface(over_under_run(PORT_TX_SCO), AUTO_RECOVERY),
    interface(port_config(PORT_TX_SCO), ENABLE_SCO_TX),
];
/// Turning it off is the one write the stock driver makes when disabling.
pub const SCO_TX_DISABLE: [Write; 1] = [interface(port_config(PORT_TX_SCO), DISABLE)];

/// The SLIMbus write the driver provides: one register of one device, one byte, acknowledged before
/// the next.
pub trait Port {
    fn write(&mut self, device: Device, offset: u16, value: u8) -> Result<()>;
}

/// Writes `writes` in order and stops at the first failure: a half-programmed port is reported, not
/// carried on with.
fn program<P: Port>(port: &mut P, writes: &[Write]) -> Result<()> {
    for write in writes {
        port.write(write.device, write.offset, write.value)?;
    }
    Ok(())
}

/// Enables the chip's SCO TX port: multichannel bit, auto recovery, then the port itself.
pub fn enable<P: Port>(port: &mut P) -> Result<()> {
    program(port, &SCO_TX_ENABLE)
}

/// Disables it again.
pub fn disable<P: Port>(port: &mut P) -> Result<()> {
    program(port, &SCO_TX_DISABLE)
}

/// The disable write, for a caller that has to name it.
pub fn disable_writes() -> &'static [Write] {
    &SCO_TX_DISABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use alloc::vec::Vec;

    #[derive(Default)]
    struct Bus {
        written: Vec<(Device, u16, u8)>,
        fail_at: Option<usize>,
    }
    impl Port for Bus {
        fn write(&mut self, device: Device, offset: u16, value: u8) -> Result<()> {
            if self.fail_at == Some(self.written.len()) {
                return Err(Error::Timeout);
            }
            self.written.push((device, offset, value));
            Ok(())
        }
    }

    #[test]
    fn the_program_goes_through_the_interface_device_with_the_base_offset() {
        // The values themselves are checked against the stock sources in `tests/oracle.rs`.
        let mut bus = Bus::default();
        enable(&mut bus).expect("enabled");
        assert_eq!(bus.written.len(), 3, "three one-byte writes, in the stock order");
        assert!(bus.written.iter().all(|(device, _, _)| *device == Device::Interface));
        assert!(bus.written.iter().all(|(_, offset, _)| *offset >= SLIM_SLAVE_REG_OFFSET));
        let mut bus = Bus::default();
        disable(&mut bus).expect("disabled");
        assert_eq!(bus.written.len(), 1);
    }

    #[test]
    fn the_register_addresses_follow_the_port_number() {
        // The stock macros, for the SCO port and one other, so a wrong port is visible.
        assert_eq!(multi_channel(0), 0x0100);
        assert_eq!(multi_channel(1), 0x0104);
        assert_eq!(over_under_run(0), 0x01f0);
        assert_eq!(over_under_run(2), 0x01f2);
        assert_eq!(port_config(0), 0x0050);
        assert_eq!(port_config(3), 0x0053);
        // And the port's own number: CHRK_SB_PGD_PORT_TX_SCO is 0.
        assert_eq!(PORT_TX_SCO, 0);
    }

    #[test]
    fn a_failed_write_stops_the_sequence() {
        for at in 0..3 {
            let mut bus = Bus { fail_at: Some(at), ..Bus::default() };
            assert_eq!(enable(&mut bus), Err(Error::Timeout));
            assert_eq!(bus.written.len(), at, "nothing after the failure is written");
        }
        let mut bus = Bus { fail_at: Some(0), ..Bus::default() };
        assert_eq!(disable(&mut bus), Err(Error::Timeout));
        assert!(bus.written.is_empty());
    }
}
