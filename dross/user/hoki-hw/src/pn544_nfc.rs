// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted NXP PN544 / PN553 / SN100 NCI-over-I2C NFC controller driver
//! (`0x28` on `i2c2`) for Fossil Gen 6 (`hoki`).

pub const PN544_I2C_ADDR: u8 = 0x28;

// NCI Control Packet commands (MT=1 CMD, PBF=0, GID=0 CORE)
pub const NCI_CORE_RESET_CMD: [u8; 4] = [0x20, 0x00, 0x01, 0x01]; // Reset Configuration = 1
pub const NCI_CORE_INIT_CMD_V1: [u8; 3] = [0x20, 0x01, 0x00];
pub const NCI_CORE_INIT_CMD_V2: [u8; 5] = [0x20, 0x01, 0x02, 0x00, 0x00];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NfcInfo {
    pub detected: bool,
    pub nci_version: u8,
    pub config_status: u8,
    pub manufacturer_id: u8,
    pub fw_version: [u8; 4],
}

pub trait NfcBus {
    type Error;
    fn write_nci(&mut self, data: &[u8]) -> Result<(), Self::Error>;
    fn read_nci(&mut self, buf: &mut [u8]) -> Result<(), Self::Error>;
    fn irq_high(&mut self) -> bool;
    fn delay_ms(&mut self, ms: u32);
}

/// Read one NCI packet (3-byte header + exact payload length) after waiting up to `timeout_ms` for IRQ.
pub fn recv_nci_packet<B: NfcBus>(bus: &mut B, out: &mut [u8; 64], timeout_ms: u32) -> Option<usize> {
    let mut ready = false;
    for _ in 0..timeout_ms {
        if bus.irq_high() {
            ready = true;
            break;
        }
        bus.delay_ms(1);
    }
    if !ready {
        return None;
    }
    let mut hdr = [0u8; 3];
    if bus.read_nci(&mut hdr).is_err() {
        return None;
    }
    let pay_len = (hdr[2] as usize).min(out.len().saturating_sub(3));
    out[0..3].copy_from_slice(&hdr);
    if pay_len > 0 && bus.read_nci(&mut out[3..3 + pay_len]).is_err() {
        return None;
    }
    Some(3 + pay_len)
}

/// Probe NXP PN544/PN553/SN100 via NCI `CORE_RESET` + `CORE_INIT` (supports both NCI 1.x and NCI 2.x).
pub fn probe_nci<B: NfcBus>(bus: &mut B) -> NfcInfo {
    let mut info = NfcInfo::default();
    if bus.write_nci(&NCI_CORE_RESET_CMD).is_err() {
        return info;
    }
    let mut pkt = [0u8; 64];
    // Read CORE_RESET_RSP (`0x40 0x00`) and optional NCI 2.0 CORE_RESET_NTF (`0x60 0x00`).
    for _ in 0..2 {
        let Some(n) = recv_nci_packet(bus, &mut pkt, 80) else {
            break;
        };
        if n >= 4 && pkt[0] == 0x40 && pkt[1] == 0x00 && pkt[3] == 0x00 {
            info.detected = true;
            if n >= 6 {
                // NCI 1.x CORE_RESET_RSP: [status, nci_ver, cfg_status]
                info.nci_version = pkt[4];
                info.config_status = pkt[5];
            }
        } else if n >= 9 && pkt[0] == 0x60 && pkt[1] == 0x00 {
            // NCI 2.x CORE_RESET_NTF: [reason, cfg_status, nci_ver, mfr_id, mfr_len, fw...]
            info.detected = true;
            info.config_status = pkt[4];
            info.nci_version = pkt[5];
            info.manufacturer_id = pkt[6];
            let mlen = (pkt[7] as usize).min(4).min(n.saturating_sub(8));
            info.fw_version[..mlen].copy_from_slice(&pkt[8..8 + mlen]);
        }
    }
    if !info.detected {
        return info;
    }

    // Send CORE_INIT matching detected NCI version (0x20+ = NCI 2.x, else NCI 1.x).
    let init_cmd: &[u8] = if info.nci_version >= 0x20 {
        &NCI_CORE_INIT_CMD_V2
    } else {
        &NCI_CORE_INIT_CMD_V1
    };
    if bus.write_nci(init_cmd).is_ok()
        && let Some(n) = recv_nci_packet(bus, &mut pkt, 80)
        && n >= 10
        && pkt[0] == 0x40
        && pkt[1] == 0x01
        && pkt[3] == 0x00
    {
        // NCI 1.x CORE_INIT_RSP carries manufacturer_id near tail; NCI 2.x already populated it in RESET_NTF.
        if info.manufacturer_id == 0 && n >= 20 {
            let n_if = pkt[8] as usize;
            let mfr_off = 17 + n_if;
            if mfr_off + 5 <= n {
                info.manufacturer_id = pkt[mfr_off];
                let mlen = (pkt[mfr_off + 1] as usize).min(4).min(n.saturating_sub(mfr_off + 2));
                info.fw_version[..mlen].copy_from_slice(&pkt[mfr_off + 2..mfr_off + 2 + mlen]);
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockNfc {
        rx_queue: &'static [&'static [u8]],
        idx: usize,
    }

    impl NfcBus for MockNfc {
        type Error = ();
        fn write_nci(&mut self, _data: &[u8]) -> Result<(), ()> {
            Ok(())
        }
        fn read_nci(&mut self, buf: &mut [u8]) -> Result<(), ()> {
            let src = self.rx_queue[self.idx];
            self.idx += 1;
            buf.copy_from_slice(&src[..buf.len()]);
            Ok(())
        }
        fn irq_high(&mut self) -> bool {
            self.idx < self.rx_queue.len()
        }
        fn delay_ms(&mut self, _ms: u32) {}
    }

    #[test]
    fn parses_nci2_reset_rsp_and_ntf() {
        static Q: &[&[u8]] = &[
            &[0x40, 0x00, 0x01],
            &[0x00],
            &[0x60, 0x00, 0x09],
            &[0x02, 0x01, 0x20, 0x04, 0x04, 0x11, 0x01, 0x0c, 0x51],
            &[0x40, 0x01, 0x07],
            &[0x00, 0x03, 0x1e, 0x03, 0x00, 0x03, 0x01],
        ];
        let mut bus = MockNfc { rx_queue: Q, idx: 0 };
        let info = probe_nci(&mut bus);
        assert!(info.detected);
        assert_eq!(info.nci_version, 0x20);
        assert_eq!(info.manufacturer_id, 0x04);
        assert_eq!(info.fw_version, [0x11, 0x01, 0x0c, 0x51]);
    }
}
