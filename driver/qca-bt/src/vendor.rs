//! Qualcomm vendor commands and events (`btqca.h`, `btqca.c`, `hci_qca.c`).

use crate::{le16, le32};

/// `EDL_PATCH_CMD_OPCODE`: vendor command carrying a sub-command byte.
pub const EDL_PATCH_CMD_OPCODE: u16 = 0xFC00;
/// `EDL_PATCH_VER_REQ_CMD`.
pub const EDL_PATCH_VER_REQ_CMD: u8 = 0x19;
/// `EDL_PATCH_TLV_REQ_CMD`.
pub const EDL_PATCH_TLV_REQ_CMD: u8 = 0x1E;
/// `MAX_SIZE_PER_TLV_SEGMENT`.
pub const MAX_SIZE_PER_TLV_SEGMENT: usize = 243;
/// `QCA_PRE_SHUTDOWN_CMD`.
pub const QCA_PRE_SHUTDOWN_CMD: u16 = 0xFC08;
/// Opcode in `qca_set_baudrate`'s literal frame `01 48 FC 01 xx`.
pub const SET_BAUDRATE_OPCODE: u16 = 0xFC48;

/// `EDL_CMD_REQ_RES_EVT`.
pub const EDL_CMD_REQ_RES_EVT: u8 = 0x00;
/// `EDL_APP_VER_RES_EVT`.
pub const EDL_APP_VER_RES_EVT: u8 = 0x02;
/// `EDL_TVL_DNLD_RES_EVT`.
pub const EDL_TVL_DNLD_RES_EVT: u8 = 0x04;
/// `EDL_SET_BAUDRATE_RSP_EVT`. Linux does not parse the baud reply; it only waits for any
/// vendor event.
pub const EDL_SET_BAUDRATE_RSP_EVT: u8 = 0x92;

/// `EDL_TAG_ID_BD_ADDR`.
pub const EDL_TAG_ID_BD_ADDR: u16 = 2;
/// `EDL_TAG_ID_HCI`.
pub const EDL_TAG_ID_HCI: u16 = 17;
/// `EDL_TAG_ID_DEEP_SLEEP`.
pub const EDL_TAG_ID_DEEP_SLEEP: u16 = 27;

/// `QCA_WCN3990_POWERON_PULSE`.
pub const POWER_ON_PULSE: u8 = 0xFC;
/// `QCA_WCN3990_POWEROFF_PULSE`.
pub const POWER_OFF_PULSE: u8 = 0xC0;
/// `QCA_WCN3991_SOC_ID`: changes the configuration file name.
pub const QCA_WCN3991_SOC_ID: u32 = 0x4001_4320;

/// `QCA_BAUDRATE_3200000` in `enum qca_baudrate`.
pub const QCA_BAUDRATE_3200000: u8 = 17;
/// `QCA_BAUDRATE_115200`.
pub const QCA_BAUDRATE_115200: u8 = 0;

/// `HCI_EV_VENDOR`.
pub const HCI_EV_VENDOR: u8 = 0xFF;
/// `HCI_EV_CMD_COMPLETE`.
pub const HCI_EV_CMD_COMPLETE: u8 = 0x0E;
/// `HCI_EV_CMD_STATUS`.
pub const HCI_EV_CMD_STATUS: u8 = 0x0F;
/// `HCI_OP_RESET`.
pub const HCI_OP_RESET: u16 = 0x0C03;

/// `qca_set_baudrate`'s whole H4 frame for a baud index.
pub const fn baud_frame(index: u8) -> [u8; 5] {
    [0x01, 0x48, 0xFC, 0x01, index]
}

/// Parameters of a patch segment command: `0x1E, length, data` (`qca_tlv_send_segment`).
pub fn segment_params(data: &[u8], out: &mut [u8; MAX_SIZE_PER_TLV_SEGMENT + 2]) -> usize {
    assert!(data.len() <= MAX_SIZE_PER_TLV_SEGMENT);
    out[0] = EDL_PATCH_TLV_REQ_CMD;
    out[1] = data.len() as u8;
    out[2..2 + data.len()].copy_from_slice(data);
    2 + data.len()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyError {
    /// Parameter length differs from what Linux requires (`-EILSEQ`).
    Length { got: usize, want: usize },
    /// `cresp` or `rtype` wrong (`-EIO`).
    WrongPacket { cresp: u8, rtype: u8 },
    /// Version reply with SoC id or ROM version zero (`-EILSEQ`).
    ZeroVersion,
    /// Segment refused by the controller. Linux v6.12 logs this and carries on; Dross stops.
    SegmentResult(u8),
}

/// `struct qca_btsoc_version`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SocVersion {
    pub product_id: u32,
    pub patch_ver: u16,
    pub rom_ver: u16,
    pub soc_id: u32,
}

impl SocVersion {
    /// Size of `struct edl_event_hdr` plus `struct qca_btsoc_version`.
    pub const REPLY_LEN: usize = 2 + 12;

    /// Vendor event parameters of the version reply, as `qca_read_soc_version` checks them for
    /// SoCs before WCN3991.
    pub fn parse(params: &[u8]) -> Result<Self, ReplyError> {
        if params.len() != Self::REPLY_LEN {
            return Err(ReplyError::Length { got: params.len(), want: Self::REPLY_LEN });
        }
        if params[0] != EDL_CMD_REQ_RES_EVT || params[1] != EDL_APP_VER_RES_EVT {
            return Err(ReplyError::WrongPacket { cresp: params[0], rtype: params[1] });
        }
        let v = Self {
            product_id: le32(params, 2),
            patch_ver: le16(params, 6),
            rom_ver: le16(params, 8),
            soc_id: le32(params, 10),
        };
        if v.soc_id == 0 || v.rom_ver == 0 {
            return Err(ReplyError::ZeroVersion);
        }
        Ok(v)
    }

    pub fn encode(&self) -> [u8; Self::REPLY_LEN] {
        let mut b = [0; Self::REPLY_LEN];
        b[0] = EDL_CMD_REQ_RES_EVT;
        b[1] = EDL_APP_VER_RES_EVT;
        b[2..6].copy_from_slice(&self.product_id.to_le_bytes());
        b[6..8].copy_from_slice(&self.patch_ver.to_le_bytes());
        b[8..10].copy_from_slice(&self.rom_ver.to_le_bytes());
        b[10..14].copy_from_slice(&self.soc_id.to_le_bytes());
        b
    }

    /// `get_soc_ver`: SoC id in the upper half, ROM version in the lower.
    pub const fn soc_ver(&self) -> u32 {
        (self.soc_id << 16) | self.rom_ver as u32
    }

    /// `qca_uart_setup`'s ROM byte for file names (all SoCs but WCN3988).
    pub const fn rom_byte(&self) -> u8 {
        let v = self.soc_ver();
        (((v & 0x0000_0f00) >> 4) | (v & 0x0000_000f)) as u8
    }

    /// File names `qca_uart_setup` asks for on WCN3990 when no name is configured.
    pub fn file_names(&self) -> FileNames {
        let rom = self.rom_byte();
        let mut patch = Name::new();
        patch.push(b"qca/crbtfw");
        patch.hex2(rom);
        patch.push(b".tlv");
        let mut nvm = Name::new();
        nvm.push(b"qca/crnv");
        nvm.hex2(rom);
        nvm.push(if self.soc_id == QCA_WCN3991_SOC_ID { b"u.bin" } else { b".bin" });
        FileNames { patch, nvm }
    }
}

/// A Linux firmware path such as `qca/crbtfw21.tlv`, without allocation.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Name {
    buf: [u8; 24],
    len: usize,
}

impl Name {
    const fn new() -> Self {
        Self { buf: [0; 24], len: 0 }
    }

    fn push(&mut self, s: &[u8]) {
        self.buf[self.len..self.len + s.len()].copy_from_slice(s);
        self.len += s.len();
    }

    fn hex2(&mut self, v: u8) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.push(&[HEX[usize::from(v >> 4)], HEX[usize::from(v & 15)]]);
    }

    /// Path as Linux passes it to `request_firmware`.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// File name without the `qca/` directory.
    pub fn file(&self) -> &str {
        &self.as_str()[4..]
    }
}

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileNames {
    pub patch: Name,
    pub nvm: Name,
}

/// A vendor event of the segment answer's type (`EDL_CMD_REQ_RES_EVT`, `EDL_TVL_DNLD_RES_EVT`),
/// whatever its length.
pub fn is_segment_reply(params: &[u8]) -> bool {
    params.len() >= 2 && params[0] == EDL_CMD_REQ_RES_EVT && params[1] == EDL_TVL_DNLD_RES_EVT
}

/// Vendor event parameters answering a segment, as `qca_tlv_send_segment` checks them for SoCs
/// before WCN3991.
pub fn parse_segment_reply(params: &[u8]) -> Result<(), ReplyError> {
    if params.len() != 3 {
        return Err(ReplyError::Length { got: params.len(), want: 3 });
    }
    if params[0] != EDL_CMD_REQ_RES_EVT || params[1] != EDL_TVL_DNLD_RES_EVT {
        return Err(ReplyError::WrongPacket { cresp: params[0], rtype: params[1] });
    }
    if params[2] != 0 {
        return Err(ReplyError::SegmentResult(params[2]));
    }
    Ok(())
}
