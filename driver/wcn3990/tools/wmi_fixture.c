/* The actual ath10k_wmi_tlv_op_gen_init with WCN3990 values: hw_params
 * num_peers/ast_skid_limit/num_wds_entries (TARGET_HL_TLV_*), the TLV firmware
 * features from ath10k_core_init_firmware_features (native-wifi decap,
 * TARGET_TLV_NUM_MSDU_DESC, TARGET_TLV_NUM_WOW_PATTERNS). */
#include <stdio.h>
#include "wmi-source.h"
static void hex(const char *name, const void *p, size_t n) {
    printf("%s ", name);
    for (size_t i = 0; i < n; i++) printf("%02x", ((const unsigned char *)p)[i]);
    puts("");
}
static void init_vector(const char *name, int services, int chunks) {
    static struct ath10k ar;
    memset(&ar, 0, sizeof(ar));
    ar.hw_params.num_peers = TARGET_HL_TLV_NUM_PEERS;
    ar.hw_params.ast_skid_limit = TARGET_HL_TLV_AST_SKID_LIMIT;
    ar.hw_params.num_wds_entries = TARGET_HL_TLV_NUM_WDS_ENTRIES;
    ar.wmi.rx_decap_mode = ATH10K_HW_TXRX_NATIVE_WIFI;
    ar.htt.max_num_pending_tx = TARGET_TLV_NUM_MSDU_DESC;
    ar.wow.max_num_patterns = TARGET_TLV_NUM_WOW_PATTERNS;
    if (services) {
        unsigned bits[] = {WMI_SERVICE_RX_FULL_REORDER, WMI_SERVICE_TX_DATA_ACK_RSSI, WMI_SERVICE_SUPPORT_EXTEND_ADDRESS};
        for (unsigned i = 0; i < 3; i++)
            ar.wmi.svc_map[bits[i] / (8 * sizeof(unsigned long))] |= 1ul << (bits[i] % (8 * sizeof(unsigned long)));
    }
    if (chunks) {
        ar.wmi.num_mem_chunks = 2;
        ar.wmi.mem_chunks[0] = (struct ath10k_mem_chunk){.paddr = 0x123456000ull, .len = 0x8000, .req_id = 3};
        ar.wmi.mem_chunks[1] = (struct ath10k_mem_chunk){.paddr = 0x40000000ull, .len = 0x100, .req_id = 7};
    }
    struct sk_buff *skb = ath10k_wmi_tlv_op_gen_init(&ar);
    hex(name, skb->data, skb->len);
}
void wmi_vectors(void) {
    init_vector("wmi-init-plain", 0, 0);
    init_vector("wmi-init-chunks", 1, 1);
    unsigned constants[] = {
        WMI_TLV_TAG_STRUCT_SERVICE_READY_EVENT, WMI_TLV_TAG_STRUCT_HAL_REG_CAPABILITIES,
        WMI_TLV_TAG_STRUCT_WLAN_HOST_MEM_REQ, WMI_TLV_TAG_STRUCT_READY_EVENT,
        WMI_TLV_TAG_STRUCT_INIT_CMD, WMI_TLV_TAG_STRUCT_RESOURCE_CONFIG,
        WMI_TLV_TAG_STRUCT_WLAN_HOST_MEMORY_CHUNK, WMI_TLV_TAG_ARRAY_UINT32, WMI_TLV_TAG_ARRAY_STRUCT,
        WMI_TLV_INIT_CMDID, WMI_TLV_SERVICE_READY_EVENTID, WMI_TLV_READY_EVENTID,
        WMI_TLV_SERVICE_RX_FULL_REORDER, WMI_TLV_SERVICE_TX_DATA_MGMT_ACK_RSSI,
        WMI_TLV_SERVICE_SUPPORT_EXTEND_ADDRESS, WMI_TLV_MAX_SERVICE,
        WMI_TLV_ABI_VER0, WMI_TLV_ABI_VER1, WMI_TLV_ABI_VER_NS0, WMI_TLV_ABI_VER_NS1,
        WMI_TLV_ABI_VER_NS2, WMI_TLV_ABI_VER_NS3,
        sizeof(struct wmi_tlv_svc_rdy_ev), sizeof(struct hal_reg_capabilities),
        sizeof(struct wlan_host_mem_req), sizeof(struct wmi_tlv_rdy_ev),
        WMI_CMD_HDR_CMD_ID_MASK, NUM_UNITS_IS_NUM_VDEVS, NUM_UNITS_IS_NUM_PEERS,
        NUM_UNITS_IS_NUM_ACTIVE_PEERS, WMI_MAX_MEM_REQS, TARGET_TLV_NUM_VDEVS, TARGET_TLV_NUM_PEERS,
        WMI_TLV_MAX_EXT_SERVICE,
    };
    hex("wmi-constants", constants, sizeof(constants));
}
