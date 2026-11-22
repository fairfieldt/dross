//! The four AP endpoints of the SDM845 IPA and the register values Linux
//! programs for them (`ipa_gsi_endpoint_data` in `ipa_data-v3.5.1.c`,
//! `ipa_endpoint_program` and friends in `ipa_endpoint.c`).
//!
//! One deliberate difference from Linux's data file: the modem-facing
//! endpoints here leave checksum offload disabled, so a packet is a plain QMAP
//! v1 header plus IP bytes in both directions with no checksum header or
//! trailer. That is the bounded shape the cellular plan asks for (6.6: "checksum
//! offload off, QMAP v1 aggregation, one mux ID"), and the OIPL link above it
//! requires complete packets with valid checksums anyway (`netstack3/IP-LINK.md`).
//! Linux's file enables uplink/downlink checksum offload on these endpoints for
//! IPA v3.5.1, so nothing below may claim this matches Linux's data byte for
//! byte; the register programming does match what Linux computes for the flags
//! it is given.

use crate::ipa;
pub use crate::ipa::Name;
use crate::reg::ipa as r;

/// `IPA_MTU`, i.e. `ETH_DATA_LEN` (`ipa_endpoint.h` L25).
pub const MTU: u32 = 1500;

/// Headroom a soft aggregation byte limit must leave for one more packet plus
/// framing: the IPA closes an aggregation when it would cross the byte limit,
/// so a full MTU and this crate's per-packet framing must still fit after it.
/// Linux subtracts `IPA_MTU + IPA_RX_BUFFER_OVERHEAD`, where the overhead is
/// skb-derived; this driver's buffers have no skb, so the reserve is the modem
/// framing (QMAP header, status element and pad).
pub const AGGR_RESERVE: u32 = MTU + 256;

/// RX aggregation byte limit in kilobytes (`ipa_aggr_size_kb`,
/// `ipa_endpoint.c` L217-232).
pub const fn aggr_size_kb(buffer_size: u32) -> u32 {
    (buffer_size - AGGR_RESERVE) / 1024
}

/// What an endpoint is configured to do.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub resource_group: u32,
    pub qmap: bool,
    pub aggregation: bool,
    pub status_enable: bool,
    pub dma_mode: bool,
    pub dma_endpoint: Option<Name>,
    pub tx: Tx,
    pub rx: Rx,
}

#[derive(Clone, Copy, Debug)]
pub struct Tx {
    pub seq_type: u32,
    pub seq_rep_type: u32,
    pub status_endpoint: Option<Name>,
}

#[derive(Clone, Copy, Debug)]
pub struct Rx {
    pub buffer_size: u32,
    /// Power-of-two payload alignment (ilog2 of the alignment in bytes).
    pub pad_align: u32,
    /// Aggregation close time, microseconds.
    pub aggr_time_limit: u32,
    pub aggr_close_eof: bool,
    pub holb_drop: bool,
}

const NO_TX: Tx = Tx { seq_type: 0, seq_rep_type: 0, status_endpoint: None };
const NO_RX: Rx = Rx { buffer_size: 0, pad_align: 0, aggr_time_limit: 0, aggr_close_eof: false, holb_drop: false };

/// One endpoint's data, as Linux's `struct ipa_gsi_endpoint_data`.
#[derive(Clone, Copy, Debug)]
pub struct Data {
    pub name: Name,
    pub channel_id: u32,
    pub endpoint_id: u32,
    pub toward_ipa: bool,
    pub tre_count: u32,
    pub event_count: u32,
    /// Maximum TREs in one transaction (`trans_tre_max`, from `tlv_count`).
    pub tlv_count: u32,
    pub filter_support: bool,
    pub config: Config,
}

/// The AP endpoints, with Linux's counts and this crate's QMAP v1 flags.
pub const DATA: [Data; 4] = [
    Data {
        name: Name::ApCommandTx,
        channel_id: 4,
        endpoint_id: 5,
        toward_ipa: true,
        tre_count: 512,
        event_count: 256,
        tlv_count: 20,
        filter_support: false,
        config: Config {
            resource_group: SRC_UL_DL,
            qmap: false,
            aggregation: false,
            status_enable: false,
            dma_mode: true,
            dma_endpoint: Some(Name::ApLanRx),
            tx: Tx { seq_type: ipa::IPA_SEQ_DMA, seq_rep_type: 0, status_endpoint: None },
            rx: NO_RX,
        },
    },
    Data {
        name: Name::ApLanRx,
        channel_id: 5,
        endpoint_id: 9,
        toward_ipa: false,
        tre_count: 256,
        event_count: 256,
        tlv_count: 8,
        filter_support: false,
        config: Config {
            resource_group: DST_UL_DL_DPL,
            qmap: false,
            aggregation: true,
            status_enable: true,
            dma_mode: false,
            dma_endpoint: None,
            tx: NO_TX,
            rx: Rx {
                buffer_size: 8192,
                pad_align: 2, // ilog2(sizeof(u32))
                aggr_time_limit: 500,
                aggr_close_eof: false,
                holb_drop: false,
            },
        },
    },
    Data {
        name: Name::ApModemTx,
        channel_id: 3,
        endpoint_id: 2,
        toward_ipa: true,
        tre_count: 512,
        event_count: 512,
        tlv_count: 16,
        filter_support: true,
        config: Config {
            resource_group: SRC_UL_DL,
            qmap: true,
            aggregation: true, // DEAGGR on the TX side
            status_enable: true,
            dma_mode: false,
            dma_endpoint: None,
            tx: Tx {
                seq_type: ipa::IPA_SEQ_2_PASS_SKIP_LAST_UC,
                seq_rep_type: ipa::IPA_SEQ_REP_DMA_PARSER,
                status_endpoint: Some(Name::ModemApRx),
            },
            rx: NO_RX,
        },
    },
    Data {
        name: Name::ApModemRx,
        channel_id: 6,
        endpoint_id: 10,
        toward_ipa: false,
        tre_count: 256,
        event_count: 256,
        tlv_count: 8,
        filter_support: false,
        config: Config {
            resource_group: DST_UL_DL_DPL,
            qmap: true,
            aggregation: true,
            status_enable: false,
            dma_mode: false,
            dma_endpoint: None,
            tx: NO_TX,
            rx: Rx { buffer_size: 8192, pad_align: 0, aggr_time_limit: 500, aggr_close_eof: true, holb_drop: false },
        },
    },
];

// Resource groups (`enum ipa_rsrc_group_id`, `ipa_data-v3.5.1.c` L27-40).
pub const SRC_LWA_DL: u32 = 0;
pub const SRC_UL_DL: u32 = 1;
pub const SRC_MHI_DMA: u32 = 2;
pub const SRC_UC_RX_Q: u32 = 3;
pub const DST_LWA_DL: u32 = 0;
pub const DST_UL_DL_DPL: u32 = 1;
pub const DST_UNUSED_2: u32 = 2;

impl Data {
    /// The name, for logs and for a quarantine tag.
    pub const fn name_str(&self) -> &'static str {
        match self.name {
            Name::ApCommandTx => "ap-command-tx",
            Name::ApLanRx => "ap-lan-rx",
            Name::ApModemTx => "ap-modem-tx",
            Name::ApModemRx => "ap-modem-rx",
            Name::ModemLanTx => "modem-lan-tx",
            Name::ModemApTx => "modem-ap-tx",
            Name::ModemApRx => "modem-ap-rx",
        }
    }
}

/// The endpoint with one of these names; only the AP endpoints are in [`DATA`].
pub fn named(name: Name) -> &'static Data {
    DATA.iter().find(|data| data.name == name).expect("AP endpoint")
}

/// Endpoint ids the modem still owns, which the AP does not program but whose
/// filter-support bits are part of Linux's `filtered` bitmap
/// (`ipa_endpoint_data` entries with `GSI_EE_MODEM`).
pub const MODEM_LAN_TX_ID: u32 = 3;
pub const MODEM_AP_RX_ID: u32 = 12;
pub const MODEM_AP_TX_ID: u32 = 6;

/// The endpoints that support filtering, as Linux builds it
/// (`ipa_endpoint_init`, `ipa_endpoint.c` L2170-2182): the AP's modem TX
/// endpoint and the two modem-owned TX endpoints.
pub const FILTERED: u64 = (1 << 2) | (1 << MODEM_LAN_TX_ID) | (1 << MODEM_AP_TX_ID);

/// The highest endpoint id in the data table (`ipa_endpoint_max`).
pub const ENDPOINT_COUNT: u32 = 13;

/// `ipa_endpoint_init_cfg`: checksum offload is off, so every field is zero.
pub fn init_cfg(_data: &Data) -> u32 {
    let reg = &r::ENDP_INIT_CFG;
    // FRAG_OFFLOAD_EN 0, CS_OFFLOAD_EN 0 (IPA_CS_OFFLOAD_NONE), metadata
    // header offset 0, CS_GEN_QMB_MASTER_SEL 0.
    reg.encode(r::endp_init_cfg::CS_OFFLOAD_EN, ipa::IPA_CS_OFFLOAD_NONE)
}

/// `ipa_endpoint_init_nat`: NAT bypass, TX endpoints only.
pub fn init_nat(data: &Data) -> Option<u32> {
    if !data.toward_ipa {
        return None;
    }
    Some(r::ENDP_INIT_NAT.encode(r::endp_init_nat::NAT_EN, ipa::IPA_NAT_TYPE_BYPASS))
}

/// `struct rmnet_map_header` offsets (`include/linux/if_rmnet.h` L9-14).
pub const QMAP_HDR_LEN: u32 = 4;
pub const QMAP_OFST_MUX_ID: u32 = 1;
pub const QMAP_OFST_PKT_LEN: u32 = 2;

/// `ipa_endpoint_init_hdr` (`ipa_endpoint.c` L785-827).
pub fn init_hdr(data: &Data) -> u32 {
    let reg = &r::ENDP_INIT_HDR;
    let mut val = 0;
    if data.config.qmap {
        val = reg.encode(r::endp_init_hdr::HDR_LEN, QMAP_HDR_LEN);
        if !data.toward_ipa {
            val |= reg.encode(r::endp_init_hdr::HDR_OFST_METADATA, QMAP_OFST_MUX_ID);
            val |= reg.bit(r::endp_init_hdr::HDR_OFST_PKT_SIZE_VALID);
            val |= reg.encode(r::endp_init_hdr::HDR_OFST_PKT_SIZE, QMAP_OFST_PKT_LEN);
        }
        val |= reg.bit(r::endp_init_hdr::HDR_OFST_METADATA_VALID);
    }
    val
}

/// `ipa_endpoint_init_hdr_ext` (`ipa_endpoint.c` L829-878).
pub fn init_hdr_ext(data: &Data) -> u32 {
    let reg = &r::ENDP_INIT_HDR_EXT;
    let mut val = 0;
    if data.config.qmap {
        val |= reg.bit(r::endp_init_hdr_ext::HDR_ENDIANNESS);
        if !data.toward_ipa {
            val |= reg.bit(r::endp_init_hdr_ext::HDR_TOTAL_LEN_OR_PAD_VALID);
            val |= reg.bit(r::endp_init_hdr_ext::HDR_PAYLOAD_LEN_INC_PADDING);
        }
    }
    if !data.toward_ipa {
        val |= reg.encode(r::endp_init_hdr_ext::HDR_PAD_TO_ALIGNMENT, data.config.rx.pad_align);
    }
    val
}

/// `ipa_endpoint_init_hdr_metadata_mask`: the QMAP mux id comes from the low
/// byte of the modem's metadata, in big-endian header byte order
/// (`ipa_endpoint.c` L881-899).
pub fn init_hdr_metadata_mask(data: &Data) -> Option<u32> {
    if data.toward_ipa {
        return None; // register not valid for TX endpoints
    }
    if !data.config.qmap {
        return Some(0);
    }
    Some(ipa::QMAP_METADATA_MASK.to_be())
}

/// `ipa_endpoint_init_mode`: TX only; DMA mode points at the endpoint whose
/// channel drains the command payloads (`ipa_endpoint.c` L902-927).
pub fn init_mode(data: &Data) -> Option<u32> {
    if !data.toward_ipa {
        return None;
    }
    let reg = &r::ENDP_INIT_MODE;
    if data.config.dma_mode {
        let dest = named(data.config.dma_endpoint.expect("DMA endpoints are named")).endpoint_id;
        Some(
            reg.encode(r::endp_init_mode::ENDP_MODE, ipa::IPA_DMA)
                | reg.encode(r::endp_init_mode::DEST_PIPE_INDEX, dest),
        )
    } else {
        Some(reg.encode(r::endp_init_mode::ENDP_MODE, ipa::IPA_BASIC))
    }
}

/// `ipa_endpoint_init_aggr` (`ipa_endpoint.c` L996-1032).
pub fn init_aggr(data: &Data) -> u32 {
    let reg = &r::ENDP_INIT_AGGR;
    if !data.config.aggregation {
        return reg.encode(r::endp_init_aggr::AGGR_EN, ipa::IPA_BYPASS_AGGR);
    }
    if data.toward_ipa {
        reg.encode(r::endp_init_aggr::AGGR_EN, ipa::IPA_ENABLE_DEAGGR)
            | reg.encode(r::endp_init_aggr::AGGR_TYPE, ipa::IPA_QCMAP)
    } else {
        let rx = data.config.rx;
        let mut val = reg.encode(r::endp_init_aggr::AGGR_EN, ipa::IPA_ENABLE_AGGR);
        val |= reg.encode(r::endp_init_aggr::AGGR_TYPE, ipa::IPA_GENERIC);
        val |= reg.encode(r::endp_init_aggr::BYTE_LIMIT, aggr_size_kb(rx.buffer_size));
        val |= reg.encode(r::endp_init_aggr::TIME_LIMIT, aggr_time_limit_ticks(rx.aggr_time_limit));
        if rx.aggr_close_eof {
            val |= reg.bit(r::endp_init_aggr::SW_EOF_ACTIVE);
        }
        val
    }
}

/// Aggregation close time in timer ticks for IPA before v4.5: round to nearest
/// of `microseconds / IPA_AGGR_GRANULARITY` (`aggr_time_limit_encode`,
/// `ipa_endpoint.c` L969-993).
pub const fn aggr_time_limit_ticks(microseconds: u32) -> u32 {
    if microseconds == 0 {
        return 0;
    }
    (microseconds + ipa::AGGR_GRANULARITY / 2) / ipa::AGGR_GRANULARITY
}

/// `ipa_endpoint_init_deaggr`: TX only, all fields zero (`ipa_endpoint.c`
/// L1173-1189).
pub fn init_deaggr(data: &Data) -> Option<u32> {
    if !data.toward_ipa {
        return None;
    }
    Some(0)
}

/// `ipa_endpoint_init_rsrc_grp` (`ipa_endpoint.c` L1192-1204).
pub fn init_rsrc_grp(data: &Data) -> u32 {
    r::ENDP_INIT_RSRC_GRP.encode(r::endp_init_rsrc_grp::ENDP_RSRC_GRP, data.config.resource_group)
}

/// `ipa_endpoint_init_seq`: TX only (`ipa_endpoint.c` L1206-1228).
pub fn init_seq(data: &Data) -> Option<u32> {
    if !data.toward_ipa {
        return None;
    }
    let reg = &r::ENDP_INIT_SEQ;
    Some(
        reg.encode(r::endp_init_seq::SEQ_TYPE, data.config.tx.seq_type)
            | reg.encode(r::endp_init_seq::SEQ_REP_TYPE, data.config.tx.seq_rep_type),
    )
}

/// `ipa_endpoint_status` (`ipa_endpoint.c` L1272-1299).
pub fn status(data: &Data) -> u32 {
    let reg = &r::ENDP_STATUS;
    let mut val = 0;
    if data.config.status_enable {
        val |= reg.bit(r::endp_status::STATUS_EN);
        if data.toward_ipa {
            let id = status_endpoint_id(data.config.tx.status_endpoint.expect("status endpoint named"));
            val |= reg.encode(r::endp_status::STATUS_ENDP, id);
        }
    }
    val
}

/// The status endpoint id for a name, including the modem-owned endpoint that
/// the AP's modem TX endpoint reports to (endpoint 12, Linux's
/// `IPA_ENDPOINT_MODEM_AP_RX`).
pub fn status_endpoint_id(name: Name) -> u32 {
    match name {
        Name::ModemApRx => MODEM_AP_RX_ID,
        other => named(other).endpoint_id,
    }
}

/// Every register write for one endpoint, in Linux's order
/// (`ipa_endpoint_program`, `ipa_endpoint.c` L1780-1807).
///
/// `None` means Linux does not write that register for this endpoint (a TX-only
/// or RX-only register), which is what keeps this from becoming a register
/// sweep. `ctrl` is separate because Linux reads-modifies-writes it to clear
/// delay mode on TX endpoints and suspend on RX ones; the driver passes the bit
/// it must clear.
#[derive(Clone, Copy, Debug)]
pub struct Program {
    pub cfg: u32,
    pub nat: Option<u32>,
    pub hdr: u32,
    pub hdr_ext: u32,
    pub hdr_metadata_mask: Option<u32>,
    pub mode: Option<u32>,
    pub aggr: u32,
    pub hol_block_en: Option<u32>,
    pub deaggr: Option<u32>,
    pub rsrc_grp: u32,
    pub seq: Option<u32>,
    pub status: u32,
}

pub fn program(data: &Data) -> Program {
    Program {
        cfg: init_cfg(data),
        nat: init_nat(data),
        hdr: init_hdr(data),
        hdr_ext: init_hdr_ext(data),
        hdr_metadata_mask: init_hdr_metadata_mask(data),
        mode: init_mode(data),
        aggr: init_aggr(data),
        hol_block_en: (!data.toward_ipa).then_some(0),
        deaggr: init_deaggr(data),
        rsrc_grp: init_rsrc_grp(data),
        seq: init_seq(data),
        status: status(data),
    }
}
