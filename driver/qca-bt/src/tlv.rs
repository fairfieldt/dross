//! Patch and configuration (NVM) files: `qca_tlv_check_data` and the segmenting loop of
//! `qca_download_firmware` (`btqca.c`), with the layouts of `btqca.h`.

use crate::vendor::{EDL_TAG_ID_BD_ADDR, EDL_TAG_ID_DEEP_SLEEP, EDL_TAG_ID_HCI, MAX_SIZE_PER_TLV_SEGMENT};
use crate::{le16, le32};

/// `struct tlv_type_hdr`.
pub const TLV_HDR_LEN: usize = 4;
/// `struct tlv_type_patch`.
pub const PATCH_HDR_LEN: usize = 24;
/// `struct tlv_type_nvm` without its data.
pub const NVM_TAG_HDR_LEN: usize = 12;

/// `TLV_TYPE_PATCH`.
pub const TLV_TYPE_PATCH: u8 = 1;
/// `TLV_TYPE_NVM`.
pub const TLV_TYPE_NVM: u8 = 2;
/// Enclosing header of NVM files with several tag sets; Linux edits only the first set.
pub const TLV_TYPE_NVM_SETS: u8 = 4;

/// `enum qca_tlv_dnld_mode` values that make the controller skip its per-segment reply.
pub const QCA_SKIP_EVT_VSE: u8 = 1;
pub const QCA_SKIP_EVT_VSE_CC: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TlvError {
    /// File shorter than its headers (Linux `-EINVAL`).
    TooShort { len: usize },
    /// NVM file shorter than the length in its header (Linux `-EINVAL`).
    NvmLength { length: usize, file: usize },
    /// NVM tag running past the tag set, or a tag Linux edits with the wrong size (`-EINVAL`).
    TagLength { tag: u16, len: u16 },
    /// Dross check: the patch file's TLV type is not 1. Linux takes the type from the caller.
    NotPatch { tlv_type: u8 },
    /// Dross check: download mode outside `enum qca_tlv_dnld_mode`.
    DownloadMode(u8),
    /// Dross check: product id differs from the expected one.
    Product { file: u16, want: u16 },
    /// Dross check: ROM build differs from the controller's ROM version.
    Rom { file: u16, controller: u16 },
    /// Dross check: patch version differs from the expected one.
    PatchVersion { file: u16, want: u16 },
}

/// `struct tlv_type_hdr` followed by `struct tlv_type_patch`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchHeader {
    pub tlv_type: u8,
    /// `type_len >> 8`.
    pub length: u32,
    pub total_size: u32,
    pub data_length: u32,
    pub format_version: u8,
    pub signature: u8,
    pub download_mode: u8,
    pub product_id: u16,
    pub rom_build: u16,
    pub patch_version: u16,
    pub entry: u32,
}

impl PatchHeader {
    /// The length check of `qca_tlv_check_data` for `TLV_TYPE_PATCH`, then the fields.
    pub fn parse(file: &[u8]) -> Result<Self, TlvError> {
        if file.len() < TLV_HDR_LEN + PATCH_HDR_LEN {
            return Err(TlvError::TooShort { len: file.len() });
        }
        let type_len = le32(file, 0);
        let p = &file[TLV_HDR_LEN..];
        Ok(Self {
            tlv_type: type_len as u8,
            length: type_len >> 8,
            total_size: le32(p, 0),
            data_length: le32(p, 4),
            format_version: p[8],
            signature: p[9],
            download_mode: p[10],
            product_id: le16(p, 12),
            rom_build: le16(p, 14),
            patch_version: le16(p, 16),
            entry: le32(p, 20),
        })
    }

    /// The controller answers only the last segment (`QCA_SKIP_EVT_VSE` or `_VSE_CC`).
    pub fn skips_replies(&self) -> bool {
        matches!(self.download_mode, QCA_SKIP_EVT_VSE | QCA_SKIP_EVT_VSE_CC)
    }
}

/// What the patch must match. Linux v6.12 checks none of these; it only logs them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchExpect {
    pub product_id: u16,
    /// The controller's ROM version from the version reply.
    pub rom_build: u16,
    pub patch_version: Option<u16>,
}

/// Linux's length check plus Dross's checks of type, download mode, product, ROM and version.
pub fn check_patch(file: &[u8], expect: &PatchExpect) -> Result<PatchHeader, TlvError> {
    let h = PatchHeader::parse(file)?;
    if h.tlv_type != TLV_TYPE_PATCH {
        return Err(TlvError::NotPatch { tlv_type: h.tlv_type });
    }
    if h.download_mode > QCA_SKIP_EVT_VSE_CC {
        return Err(TlvError::DownloadMode(h.download_mode));
    }
    if h.product_id != expect.product_id {
        return Err(TlvError::Product { file: h.product_id, want: expect.product_id });
    }
    if h.rom_build != expect.rom_build {
        return Err(TlvError::Rom { file: h.rom_build, controller: expect.rom_build });
    }
    if let Some(want) = expect.patch_version
        && h.patch_version != want
    {
        return Err(TlvError::PatchVersion { file: h.patch_version, want });
    }
    Ok(h)
}

/// One edited byte.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteEdit {
    /// Offset in the file.
    pub offset: usize,
    pub before: u8,
    pub after: u8,
}

impl ByteEdit {
    pub fn changed(&self) -> bool {
        self.before != self.after
    }
}

/// What `qca_tlv_check_data` did to an NVM file.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NvmEdits {
    /// Type of the tag set Linux looked at (after an enclosing type 4).
    pub tlv_type: u8,
    pub tags: u16,
    /// Last tag 17: byte 0 with bit 7 (in-band sleep) set, byte 2 the baud index.
    pub ibs: Option<ByteEdit>,
    pub baud: Option<ByteEdit>,
    /// Last tag 27: byte 0 with bit 0 (deep sleep) set.
    pub deep_sleep: Option<ByteEdit>,
    /// Tag 2: the file's default device address.
    pub bd_addr: Option<[u8; 6]>,
}

impl NvmEdits {
    /// Number of bytes whose value changed.
    pub fn changed(&self) -> usize {
        [self.ibs, self.baud, self.deep_sleep].iter().flatten().filter(|e| e.changed()).count()
    }
}

fn edit(file: &mut [u8], offset: usize, value: u8) -> ByteEdit {
    let before = file[offset];
    file[offset] = value;
    ByteEdit { offset, before, after: value }
}

/// `qca_tlv_check_data` for `TLV_TYPE_NVM` on SoCs before WCN3991: checks the tag set and, in
/// place, sets in-band sleep and the baud index in tag 17 and deep sleep in tag 27. Setting a bit
/// that is already set, or writing the byte already there, leaves the file unchanged. As in
/// Linux, tags edited before an error stay edited.
pub fn edit_nvm(file: &mut [u8], baud_index: u8) -> Result<NvmEdits, TlvError> {
    if file.len() < TLV_HDR_LEN {
        return Err(TlvError::TooShort { len: file.len() });
    }
    let mut start = 0;
    let mut type_len = le32(file, 0);
    if type_len as u8 == TLV_TYPE_NVM_SETS {
        if file.len() < 2 * TLV_HDR_LEN {
            return Err(TlvError::TooShort { len: file.len() });
        }
        start = TLV_HDR_LEN;
        type_len = le32(file, start);
    }
    let length = (type_len >> 8) as usize;
    let mut out = NvmEdits { tlv_type: type_len as u8, ..NvmEdits::default() };
    if out.tlv_type != TLV_TYPE_NVM {
        return Ok(out);
    }
    let data = start + TLV_HDR_LEN;
    if file.len() < length + data {
        return Err(TlvError::NvmLength { length, file: file.len() });
    }
    // Linux: `while (idx < length - sizeof(struct tlv_type_nvm))` compares as size_t, so a set
    // shorter than one tag header wraps and the first tag fails its length check.
    if length < NVM_TAG_HDR_LEN {
        let tag_len = file.get(data + 2..data + 4).map_or(0, |b| le16(b, 0));
        return Err(TlvError::TagLength { tag: file.get(data..data + 2).map_or(0, |b| le16(b, 0)), len: tag_len });
    }
    let mut idx = 0;
    while idx < length - NVM_TAG_HDR_LEN {
        let at = data + idx;
        let tag = le16(file, at);
        let tag_len = le16(file, at + 2);
        if length < idx + NVM_TAG_HDR_LEN + usize::from(tag_len) {
            return Err(TlvError::TagLength { tag, len: tag_len });
        }
        let body = at + NVM_TAG_HDR_LEN;
        match tag {
            EDL_TAG_ID_BD_ADDR => {
                if tag_len != 6 {
                    return Err(TlvError::TagLength { tag, len: tag_len });
                }
                let mut a = [0; 6];
                a.copy_from_slice(&file[body..body + 6]);
                out.bd_addr = Some(a);
            }
            EDL_TAG_ID_HCI => {
                if tag_len < 3 {
                    return Err(TlvError::TagLength { tag, len: tag_len });
                }
                out.ibs = Some(edit(file, body, file[body] | 0x80));
                out.baud = Some(edit(file, body + 2, baud_index));
            }
            EDL_TAG_ID_DEEP_SLEEP => {
                if tag_len < 1 {
                    return Err(TlvError::TagLength { tag, len: tag_len });
                }
                out.deep_sleep = Some(edit(file, body, file[body] | 0x01));
            }
            _ => {}
        }
        out.tags += 1;
        idx += NVM_TAG_HDR_LEN + usize::from(tag_len);
    }
    Ok(out)
}

/// One segment as `qca_download_firmware` sends it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segment<'a> {
    pub index: usize,
    pub offset: usize,
    pub data: &'a [u8],
    /// The controller answers this segment and the host waits for it.
    pub reply: bool,
}

/// Segments of at most 243 bytes. With download mode 1 or 3 only the last is answered; once the
/// mode drops to "none" it stays there, as `config->dnld_mode` does.
#[derive(Clone, Debug)]
pub struct Segments<'a> {
    data: &'a [u8],
    offset: usize,
    index: usize,
    mode: u8,
}

/// Segments of a patch (its own download mode) or an NVM file (mode 0: every segment answered).
pub fn segments(data: &[u8], download_mode: u8) -> Segments<'_> {
    Segments { data, offset: 0, index: 0, mode: download_mode }
}

impl<'a> Iterator for Segments<'a> {
    type Item = Segment<'a>;

    fn next(&mut self) -> Option<Segment<'a>> {
        let remain = self.data.len() - self.offset;
        if remain == 0 {
            return None;
        }
        let size = remain.min(MAX_SIZE_PER_TLV_SEGMENT);
        if remain == size || size < MAX_SIZE_PER_TLV_SEGMENT {
            self.mode = 0;
        }
        let s = Segment {
            index: self.index,
            offset: self.offset,
            data: &self.data[self.offset..self.offset + size],
            reply: !matches!(self.mode, QCA_SKIP_EVT_VSE | QCA_SKIP_EVT_VSE_CC),
        };
        self.offset += size;
        self.index += 1;
        Some(s)
    }
}
