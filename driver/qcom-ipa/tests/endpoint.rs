//! Endpoint register values, checked against what Linux's
//! `ipa_endpoint_program` computes for the same data with checksum offload off.
//!
//! Each expected number is written out with the fields it is made of, so a
//! change to a field or a mask shows up as a specific failing assertion rather
//! than "the value changed".

use qcom_ipa::endpoint::{self, Name, program};
use qcom_ipa::ipa::{self};
use qcom_ipa::reg::ipa as r;

fn data(name: Name) -> &'static endpoint::Data {
    endpoint::named(name)
}

#[test]
fn command_tx_endpoint() {
    let d = data(Name::ApCommandTx);
    assert_eq!(d.channel_id, 4);
    assert_eq!(d.endpoint_id, 5);
    assert!(d.toward_ipa);
    assert_eq!((d.tre_count, d.event_count, d.tlv_count), (512, 256, 20));
    let p = program(d);
    assert_eq!(p.cfg, 0, "no checksum offload: CS_OFFLOAD_EN none, no fragmentation");
    assert_eq!(p.nat, Some(0), "NAT bypass");
    assert_eq!(p.hdr, 0, "no QMAP header on the command channel");
    assert_eq!(p.hdr_ext, 0);
    assert_eq!(p.hdr_metadata_mask, None, "register not valid for TX");
    // DMA mode to the LAN RX endpoint (9): ENDP_MODE 3, DEST_PIPE_INDEX 9.
    assert_eq!(p.mode, Some(3 | (9 << 4)));
    assert_eq!(p.aggr, 0, "aggregation bypassed");
    assert_eq!(p.hol_block_en, None, "RX-only register");
    assert_eq!(p.deaggr, Some(0));
    assert_eq!(p.rsrc_grp, endpoint::SRC_UL_DL);
    assert_eq!(p.seq, Some(ipa::IPA_SEQ_DMA));
    assert_eq!(p.status, 0);
}

#[test]
fn lan_rx_exception_endpoint() {
    let d = data(Name::ApLanRx);
    assert_eq!((d.channel_id, d.endpoint_id), (5, 9));
    assert!(!d.toward_ipa);
    assert_eq!((d.tre_count, d.event_count, d.tlv_count), (256, 256, 8));
    let p = program(d);
    assert_eq!(p.cfg, 0);
    assert_eq!(p.nat, None, "TX-only register");
    assert_eq!(p.hdr, 0);
    // HDR_PAD_TO_ALIGNMENT = ilog2(4) = 2.
    assert_eq!(p.hdr_ext, r::ENDP_INIT_HDR_EXT.encode(r::endp_init_hdr_ext::HDR_PAD_TO_ALIGNMENT, 2));
    assert_eq!(p.hdr_metadata_mask, Some(0), "no QMAP, so no metadata to extract");
    assert_eq!(p.mode, None, "TX-only register");
    // AGGR_EN enable, AGGR_TYPE generic, BYTE_LIMIT 6 KB for 8192-byte buffers,
    // TIME_LIMIT one 500 us tick, no end-of-frame close.
    assert_eq!(endpoint::aggr_size_kb(8192), 6);
    let expected = 1 | (4 << 2) | (6 << 5) | (1 << 10);
    assert_eq!(p.aggr, expected);
    assert_eq!(p.hol_block_en, Some(0), "head-of-line blocking off");
    assert_eq!(p.deaggr, None);
    assert_eq!(p.rsrc_grp, endpoint::DST_UL_DL_DPL);
    assert_eq!(p.seq, None);
    assert_eq!(p.status, 1, "STATUS_EN: this endpoint consumes IPA status elements");
}

#[test]
fn modem_tx_endpoint() {
    let d = data(Name::ApModemTx);
    assert_eq!((d.channel_id, d.endpoint_id), (3, 2));
    assert!(d.toward_ipa);
    assert!(d.filter_support, "Linux's filtered bitmap includes endpoint 2");
    let p = program(d);
    // QMAP TX: header length 4 with metadata offset valid.
    assert_eq!(p.hdr, 4 | (1 << 6));
    assert_eq!(p.hdr_ext, 1, "big-endian QMAP header fields");
    assert_eq!(p.mode, Some(0), "basic mode, not DMA");
    // Deaggregation of the modem's QMAP aggregation, type QCMAP.
    assert_eq!(p.aggr, ipa::IPA_ENABLE_DEAGGR | (ipa::IPA_QCMAP << 2));
    assert_eq!(p.deaggr, Some(0));
    // Two-pass sequencer with the DMA parser for replicated packets.
    assert_eq!(p.seq, Some(ipa::IPA_SEQ_2_PASS_SKIP_LAST_UC | (ipa::IPA_SEQ_REP_DMA_PARSER << 8)));
    // Status elements go to the modem's AP RX endpoint, 12: STATUS_EN, ENDP 12.
    assert_eq!(p.status, 1 | (12 << 1));
    assert_eq!(endpoint::status_endpoint_id(Name::ModemApRx), 12);
}

#[test]
fn modem_rx_endpoint() {
    let d = data(Name::ApModemRx);
    assert_eq!((d.channel_id, d.endpoint_id), (6, 10));
    assert!(!d.toward_ipa);
    let p = program(d);
    // QMAP RX: header length 4; the mux id goes at byte 1 and the length at
    // byte 2 of the header the IPA builds.
    let hdr = 4
        | (1 << 7)      // HDR_OFST_METADATA = offsetof(mux_id)
        | (1 << 19)     // HDR_OFST_PKT_SIZE_VALID
        | (2 << 20)     // HDR_OFST_PKT_SIZE = offsetof(pkt_len)
        | (1 << 6); // HDR_OFST_METADATA_VALID
    assert_eq!(p.hdr, hdr);
    // Big endian header, total length/pad valid, payload length includes pad.
    assert_eq!(p.hdr_ext, 1 | 2 | 8);
    // The mux id is the low byte of the modem's metadata, in header byte order.
    assert_eq!(p.hdr_metadata_mask, Some(0xff00_0000));
    // Aggregation closes on end of frame as well as the byte limit.
    let aggr = 1 | (4 << 2) | (6 << 5) | (1 << 10) | (1 << 21);
    assert_eq!(p.aggr, aggr);
    assert_eq!(p.hol_block_en, Some(0));
    assert_eq!(p.status, 0, "no status elements on this endpoint in the v3.5.1 data");
}

#[test]
fn filtered_bitmap_matches_linux_data() {
    // Endpoints 2 (AP modem TX), 3 and 6 (the modem's own TX endpoints).
    assert_eq!(endpoint::FILTERED, (1 << 2) | (1 << 3) | (1 << 6));
    // The filter table holds the bitmap plus one entry per filtering endpoint.
    assert_eq!(1 + endpoint::FILTERED.count_ones(), 4);
    assert!(4 <= qcom_ipa::mem::FILTER_COUNT + 1);
    // Route tables hold the modem's eight entries plus at least the AP's one.
    assert!(qcom_ipa::mem::ROUTE_COUNT >= qcom_ipa::mem::MODEM_ROUTE_COUNT + 1);
}

#[test]
fn aggregation_reserve_is_a_full_mtu_and_framing() {
    // Soft aggregation closes after crossing the limit, so one more full
    // packet must still fit in the buffer after it.
    assert_eq!(endpoint::AGGR_RESERVE, endpoint::MTU + 256);
    assert!(endpoint::aggr_size_kb(4096) * 1024 + endpoint::AGGR_RESERVE <= 4096);
}
