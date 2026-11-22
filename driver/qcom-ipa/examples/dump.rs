//! Print every table and constant the driver relies on as JSON, for
//! `tools/check-source.py` to compare with the pinned Linux v6.12 sources.
//!
//! Run with `cargo run --example dump`. Nothing here touches hardware.

use qcom_ipa::{cmd, endpoint, gsi, ipa, link, mem, qmap, reg};

fn main() {
    let mut out = String::new();
    out.push_str("{\n");

    out.push_str("  \"regs\": {");
    for (window, (name, regs)) in reg::table().into_iter().enumerate() {
        if window != 0 {
            out.push(',');
        }
        out.push_str(&format!("\n    \"{name}\": ["));
        for (i, (reg_name, reg)) in regs.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            let masks: Vec<String> = reg.fmask.iter().map(|m| m.to_string()).collect();
            out.push_str(&format!(
                "\n      {{\"name\": \"{reg_name}\", \"offset\": {}, \"stride\": {}, \"fmask\": [{}]}}",
                reg.offset,
                reg.stride,
                masks.join(", ")
            ));
        }
        out.push_str("\n    ]");
    }
    out.push_str("\n  },\n");

    out.push_str("  \"mem\": [");
    for (i, region) in mem::LAYOUT.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        let id = format!("{:?}", region.id);
        out.push_str(&format!(
            "\n    {{\"id\": \"{id}\", \"offset\": {}, \"size\": {}, \"canary_count\": {}}}",
            region.offset, region.size, region.canary_count
        ));
    }
    out.push_str("\n  ],\n");

    out.push_str("  \"endpoints\": [");
    for (i, data) in endpoint::DATA.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "\n    {{\"name\": \"{:?}\", \"channel_id\": {}, \"endpoint_id\": {}, \"toward_ipa\": {}, \
             \"tre_count\": {}, \"event_count\": {}, \"tlv_count\": {}, \"filter_support\": {}}}",
            data.name,
            data.channel_id,
            data.endpoint_id,
            data.toward_ipa,
            data.tre_count,
            data.event_count,
            data.tlv_count,
            data.filter_support
        ));
    }
    out.push_str("\n  ],\n");

    out.push_str(&format!(
        "  \"constants\": {{\n    \"GSI_RING_ELEMENT_SIZE\": {},\n    \"GSI_EVT_RING_INT_MODT\": {},\n    \
         \"GSI_CMD_TIMEOUT_US\": {},\n    \"GSI_CHANNEL_STOP_RETRIES\": {},\n    \
         \"GSI_CHANNEL_COUNT_MAX\": {},\n    \"GSI_EVT_RING_COUNT_MAX\": {},\n    \"GSI_EE_AP\": {},\n    \
         \"GSI_CHANNEL_TYPE_GPI\": {},\n    \"IPA_BCR_V3_5_1\": {},\n    \"QSB_DDR_MAX_WRITES\": {},\n    \
         \"QSB_DDR_MAX_READS\": {},\n    \"QSB_PCIE_MAX_WRITES\": {},\n    \"QSB_PCIE_MAX_READS\": {},\n    \
         \"TIMER_FREQUENCY\": {},\n    \"AGGR_GRANULARITY\": {},\n    \"AGGR_GRANULARITY_VAL\": {},\n    \
         \"IDLE_INDICATION_DEBOUNCE\": {},\n    \"QMAP_METADATA_MASK\": {},\n    \"IPA_SEQ_DMA\": {},\n    \
         \"IPA_SEQ_2_PASS_SKIP_LAST_UC\": {},\n    \"IPA_SEQ_REP_DMA_PARSER\": {},\n    \
         \"IPA_CS_OFFLOAD_NONE\": {},\n    \"IPA_NAT_TYPE_BYPASS\": {},\n    \"IPA_MODE_DMA\": {},\n    \
         \"IPA_MODE_BASIC\": {},\n    \"IPA_ENABLE_AGGR\": {},\n    \"IPA_ENABLE_DEAGGR\": {},\n    \
         \"IPA_BYPASS_AGGR\": {},\n    \"IPA_GENERIC\": {},\n    \"IPA_QCMAP\": {},\n    \
         \"IPA_IRQ_UC_0\": {},\n    \"IPA_IRQ_UC_1\": {},\n    \"IPA_IRQ_TX_SUSPEND\": {},\n    \
         \"IPA_MTU\": {},\n    \"IPA_MEM_MAX\": {},\n    \"IPA_LOCAL_MEM_SIZE\": {},\n    \
         \"IPA_REG_BASE\": {},\n    \"IPA_REG_SIZE\": {},\n    \"IPA_SHARED_BASE\": {},\n    \
         \"IPA_SHARED_SIZE\": {},\n    \"GSI_BASE\": {},\n    \"GSI_SIZE\": {},\n    \
         \"IPA_IRQ_SPI\": {},\n    \"GSI_IRQ_SPI\": {},\n    \"MODEM_ROUTE_COUNT\": {},\n    \
         \"FILTER_COUNT\": {},\n    \"ROUTE_COUNT\": {},\n    \"MEM_CANARY\": {},\n    \
         \"QMAP_HEADER_LEN\": {},\n    \"QMAP_PAD_LEN_MASK\": {},\n    \"QMAP_NEXT_HEADER_FLAG\": {},\n    \
         \"QMAP_CMD_FLAG\": {},\n    \"CMD_HDR_INIT_LOCAL\": {},\n    \"CMD_DMA_SHARED_MEM\": {},\n    \
         \"CMD_IP_V4_ROUTING_INIT\": {},\n    \"CMD_IP_V6_ROUTING_INIT\": {},\n    \
         \"CMD_IP_V4_FILTER_INIT\": {},\n    \"CMD_IP_V6_FILTER_INIT\": {},\n    \
         \"LINK_MTU\": {},\n    \"LINK_MUX_ID\": {}\n  }}\n",
        gsi::RING_ELEMENT_SIZE,
        gsi::EVT_RING_INT_MODT,
        gsi::CMD_TIMEOUT_US,
        gsi::CHANNEL_STOP_RETRIES,
        gsi::CHANNEL_COUNT_MAX,
        gsi::EVT_RING_COUNT_MAX,
        gsi::EE_AP,
        gsi::GSI_CHANNEL_TYPE_GPI,
        ipa::BCR_V3_5_1,
        ipa::QSB_DDR_MAX_WRITES,
        ipa::QSB_DDR_MAX_READS,
        ipa::QSB_PCIE_MAX_WRITES,
        ipa::QSB_PCIE_MAX_READS,
        ipa::TIMER_FREQUENCY,
        ipa::AGGR_GRANULARITY,
        ipa::aggr_granularity_val(ipa::AGGR_GRANULARITY),
        ipa::IDLE_INDICATION_DEBOUNCE,
        ipa::QMAP_METADATA_MASK,
        ipa::IPA_SEQ_DMA,
        ipa::IPA_SEQ_2_PASS_SKIP_LAST_UC,
        ipa::IPA_SEQ_REP_DMA_PARSER,
        ipa::IPA_CS_OFFLOAD_NONE,
        ipa::IPA_NAT_TYPE_BYPASS,
        ipa::IPA_DMA,
        ipa::IPA_BASIC,
        ipa::IPA_ENABLE_AGGR,
        ipa::IPA_ENABLE_DEAGGR,
        ipa::IPA_BYPASS_AGGR,
        ipa::IPA_GENERIC,
        ipa::IPA_QCMAP,
        ipa::IRQ_UC_0,
        ipa::IRQ_UC_1,
        ipa::IRQ_TX_SUSPEND,
        endpoint::MTU,
        mem_max(),
        ipa::LOCAL_MEM_SIZE,
        ipa::REG_BASE,
        ipa::REG_SIZE,
        ipa::SHARED_BASE,
        ipa::SHARED_SIZE,
        ipa::GSI_BASE,
        ipa::GSI_SIZE,
        ipa::IPA_IRQ_SPI,
        ipa::GSI_IRQ_SPI,
        mem::MODEM_ROUTE_COUNT,
        mem::FILTER_COUNT,
        mem::ROUTE_COUNT,
        mem::CANARY,
        qmap::HEADER_LEN,
        qmap::PAD_LEN_MASK,
        qmap::NEXT_HEADER_FLAG,
        qmap::CMD_FLAG,
        cmd::HDR_INIT_LOCAL,
        cmd::DMA_SHARED_MEM,
        cmd::IP_V4_ROUTING_INIT,
        cmd::IP_V6_ROUTING_INIT,
        cmd::IP_V4_FILTER_INIT,
        cmd::IP_V6_FILTER_INIT,
        link::MTU,
        link::MUX_ID,
    ));

    out.push_str("}\n");
    print!("{out}");
}

/// `IPA_MEM_MAX` is two pages on the platforms Linux supports; this crate
/// carries the number rather than a page size, since it has no page abstraction.
fn mem_max() -> usize {
    8192
}
