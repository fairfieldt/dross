//! ath10k SNOC QMI WLFW v1 control records (Linux v6.12 qmi_wlfw_v01.c).
use crate::{
    Error, Result, le32, le64,
    qmi::{Builder, Kind, Message},
};
use alloc::vec::Vec;

pub const IND_REGISTER: u16 = 0x20;
pub const FW_READY: u16 = 0x21;
pub const WLAN_MODE: u16 = 0x22;
pub const WLAN_CONFIG: u16 = 0x23;
pub const CAPABILITIES: u16 = 0x24;
pub const BOARD_DOWNLOAD: u16 = 0x25;
pub const CAL_REPORT: u16 = 0x26;
pub const MSA_READY_IND: u16 = 0x2b;
pub const MSA_INFO: u16 = 0x2d;
pub const MSA_READY: u16 = 0x2e;
pub const HOST_CAPABILITIES: u16 = 0x34;
pub const BOARD_CHUNK: usize = 6144;
/// IND_REGISTER fw_status bit QMI_WLFW_FW_READY_V01 (qmi_wlfw_v01.h).
pub const FW_STATUS_READY: u64 = 0x02;
/// Linux v6.12 include/linux/soc/qcom/qmi.h.
pub const QMI_RESULT_FAILURE: u16 = 1;
pub const QMI_ERR_NOT_SUPPORTED: u16 = 94;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MsaRange {
    base: u64,
    size: u32,
}
impl MsaRange {
    pub fn new(base: u64, size: u32) -> Result<Self> {
        if size == 0 || base.checked_add(size as u64).is_none() {
            return Err(Error::Range);
        }
        Ok(Self { base, size })
    }
    pub fn base(self) -> u64 {
        self.base
    }
    pub fn size(self) -> u32 {
        self.size
    }
}

#[derive(Clone, Copy)]
pub enum Request<'a> {
    Indications,
    /// Enchilada's qcom,snoc-host-cap-8bit-quirk; daemon support is false.
    HostCapabilities,
    MsaInfo(MsaRange),
    /// The executor must first prove the SCM assignment of every returned region.
    MsaReady,
    Capabilities,
    BoardChunk {
        board: &'a [u8],
        segment: u32,
    },
    /// Normal mission mode. Radio enable requires the executor's complete startup proof.
    Mission,
    Configuration(crate::config::Configuration<'a>),
    Off,
    /// ath10k_qmi_send_cal_report_req without cal data or XO calibration: meta_data_len 0.
    CalReport,
}
impl Request<'_> {
    pub fn id(self) -> u16 {
        match self {
            Self::Indications => IND_REGISTER,
            Self::HostCapabilities => HOST_CAPABILITIES,
            Self::MsaInfo(_) => MSA_INFO,
            Self::MsaReady => MSA_READY,
            Self::Capabilities => CAPABILITIES,
            Self::BoardChunk { .. } => BOARD_DOWNLOAD,
            Self::Mission | Self::Off => WLAN_MODE,
            Self::Configuration(_) => WLAN_CONFIG,
            Self::CalReport => CAL_REPORT,
        }
    }
    pub fn encode(self, transaction: u16) -> Result<Vec<u8>> {
        let mut b = Builder::new(Kind::Request, transaction, self.id());
        match self {
            Self::Indications => {
                b.field(0x10, &[1])?;
                b.field(0x13, &[1])?;
                b.field(0x15, &0x4b4e454cu32.to_le_bytes())?;
            }
            Self::HostCapabilities => b.field(0x10, &[0])?,
            Self::MsaInfo(range) => {
                b.field(1, &range.base.to_le_bytes())?;
                b.field(2, &range.size.to_le_bytes())?;
            }
            Self::BoardChunk { board, segment } => {
                if board.is_empty() || board.len() > u32::MAX as usize {
                    return Err(Error::Length);
                }
                let start = (segment as usize).checked_mul(BOARD_CHUNK).ok_or(Error::Range)?;
                let data = board.get(start..).filter(|b| !b.is_empty()).ok_or(Error::Range)?;
                let count = data.len().min(BOARD_CHUNK);
                b.field(1, &[1])?;
                b.field(0x10, &0u32.to_le_bytes())?;
                b.field(0x11, &(board.len() as u32).to_le_bytes())?;
                b.field(0x12, &segment.to_le_bytes())?;
                let mut value = Vec::with_capacity(count + 2);
                value.extend_from_slice(&(count as u16).to_le_bytes());
                value.extend_from_slice(&data[..count]);
                b.field(0x13, &value)?;
                b.field(0x14, &[u8::from(count == data.len())])?;
            }
            Self::Mission | Self::Off => {
                let mode = if matches!(self, Self::Mission) { 0u32 } else { 4 };
                b.field(1, &mode.to_le_bytes())?;
                b.field(0x10, &[0])?; // hw_debug=0, as ath10k_qmi_wlan_mode_send.
            }
            Self::Configuration(config) => config.encode(&mut b)?,
            // qmi_encdec writes a zero QMI_DATA_LEN and skips the empty array.
            Self::CalReport => b.field(1, &[0])?,
            Self::MsaReady | Self::Capabilities => {}
        }
        Ok(b.finish())
    }
}

pub fn registered_status(response: Message<'_>) -> Result<Option<u64>> {
    if response.id != IND_REGISTER {
        return Err(Error::Correlation);
    }
    response.status()?;
    response.field(0x10)?.map(le64).transpose()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MsaRegion {
    pub base: u64,
    pub size: u32,
    pub secure: bool,
}

pub fn msa_regions(response: Message<'_>, grant: MsaRange) -> Result<Vec<MsaRegion>> {
    if response.id != MSA_INFO {
        return Err(Error::Correlation);
    }
    response.status()?;
    let b = response.required(3)?;
    let count = *b.first().ok_or(Error::Length)? as usize;
    // QMI_WLFW_MAX_MEM_REG_V01 is 2; ath10k accepts an empty list.
    if count > 2 || b.len() != 1 + count * 13 {
        return Err(Error::Length);
    }
    let mut regions: Vec<MsaRegion> = Vec::with_capacity(count);
    for bytes in b[1..].chunks_exact(13) {
        let base = le64(&bytes[..8])?;
        let size = le32(&bytes[8..12])?;
        let end = base.checked_add(size as u64).ok_or(Error::Range)?;
        if size == 0 || base < grant.base || end > grant.base + grant.size as u64 || bytes[12] > 1 {
            return Err(Error::Range);
        }
        if regions.iter().any(|r| base < r.base + r.size as u64 && r.base < end) {
            return Err(Error::Range);
        }
        regions.push(MsaRegion { base, size, secure: bytes[12] != 0 });
    }
    Ok(regions)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities<'a> {
    pub chip: Option<(u32, u32)>,
    pub board: Option<u32>,
    pub soc: Option<u32>,
    pub build_id: Option<&'a [u8]>,
}
pub fn capabilities(response: Message<'_>) -> Result<Capabilities<'_>> {
    if response.id != CAPABILITIES {
        return Err(Error::Correlation);
    }
    response.status()?;
    let chip = response
        .field(0x10)?
        .map(|b| {
            if b.len() != 8 {
                return Err(Error::Length);
            }
            Ok((le32(&b[..4])?, le32(&b[4..])?))
        })
        .transpose()?;
    let board = response.field(0x11)?.map(le32).transpose()?;
    let soc = response.field(0x12)?.map(le32).transpose()?;
    let build_id = response.field(0x14)?;
    if build_id.is_some_and(|b| b.len() > 128) {
        return Err(Error::Length);
    }
    Ok(Capabilities { chip, board, soc, build_id })
}

/// ath10k_qmi_host_cap_send_sync: older firmware's NOT_SUPPORTED is not fatal.
/// Returns false when the firmware does not support the request.
pub fn host_capabilities_status(response: Message<'_>) -> Result<bool> {
    if response.id != HOST_CAPABILITIES {
        return Err(Error::Correlation);
    }
    match response.status() {
        Ok(()) => Ok(true),
        Err(Error::Remote { error: QMI_ERR_NOT_SUPPORTED, .. }) => Ok(false),
        Err(e) => Err(e),
    }
}

/// ath10k_qmi_bdf_dnld_send_sync: on the last segment a failed result is
/// tolerated (the firmware reports a BDF CRC mismatch but still uses it). Linux
/// compares the result with QMI_ERR_MALFORMED_MSG_V01 (1), which equals
/// QMI_RESULT_FAILURE_V01, so any failure result on `end` is accepted.
/// Returns the tolerated error code.
pub fn board_status(response: Message<'_>, end: bool) -> Result<Option<u16>> {
    if response.id != BOARD_DOWNLOAD {
        return Err(Error::Correlation);
    }
    match response.status() {
        Ok(()) => Ok(None),
        Err(Error::Remote { result: QMI_RESULT_FAILURE, error }) if end => Ok(Some(error)),
        Err(e) => Err(e),
    }
}

/// Number of BDF_DOWNLOAD segments for `len` bytes.
pub fn board_segments(len: usize) -> Result<u32> {
    if len == 0 || len > u32::MAX as usize {
        return Err(Error::Length);
    }
    u32::try_from(len.div_ceil(BOARD_CHUNK)).map_err(|_| Error::Range)
}
