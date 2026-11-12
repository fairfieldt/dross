/* The actual ath10k HTT set-up generators for a 64-bit target with the WCN3990
 * rx descriptor ops: frag-desc bank (continuous_frag_desc, no peer flow
 * control), RX ring (all ring flags, wcn3990 descriptor offsets) and the v2
 * aggregation config with the ath10k defaults; plus the descriptor layout. */
#include <stdio.h>
#include "htt-source.h"
static void hex(const char *name, const void *p, size_t n) {
    printf("%s ", name);
    for (size_t i = 0; i < n; i++) printf("%02x", ((const unsigned char *)p)[i]);
    puts("");
}
void htt_vectors(void) {
    static const struct ath10k_htt_rx_desc_ops ops = {
        .rx_desc_size = sizeof(struct htt_rx_desc_v2),
        .rx_desc_get_offsets = ath10k_rx_desc_wcn3990_get_offsets,
    };
    static struct {struct {unsigned long fw_features[1];} fw_file;} fw;
    static struct ath10k ar = {.hw_params = {.continuous_frag_desc = true, .rx_desc_ops = &ops}};
    static struct ath10k_htt htt;
    /* After ath10k_htt_rx_ring_refill with wcn3990 rx_ring_fill_level. */
    static u32 alloc_idx = HTT_RX_RING_FILL_LEVEL_DUAL_MAC;
    ar.running_fw = (void *)&fw;
    htt.ar = &ar;
    htt.eid = 1;
    htt.max_num_pending_tx = 1024 + 32;
    htt.frag_desc.paddr = 0x12010000;
    htt.rx_ring.alloc_idx.vaddr = &alloc_idx;
    htt.rx_ring.alloc_idx.paddr = 0x12000000;
    htt.rx_ring.base_paddr = 0x12001000;
    htt.rx_ring.size = HTT_RX_RING_SIZE;
    ath10k_htt_send_frag_desc_bank_cfg_64(&htt);
    hex("htt-frag-desc-bank", htt_last->data, htt_last->len);
    ath10k_htt_send_rx_ring_cfg_64(&htt);
    hex("htt-rx-ring-cfg", htt_last->data, htt_last->len);
    ath10k_htt_h2t_aggr_cfg_msg_v2(&htt, 64, 3);
    hex("htt-aggr-cfg", htt_last->data, htt_last->len);
    unsigned layout[] = {
        sizeof(struct htt_rx_desc_v2), offsetof(struct htt_rx_desc_v2, attention),
        offsetof(struct htt_rx_desc_v2, msdu_payload), sizeof(struct htt_msdu_ext_desc_64),
        RX_ATTENTION_FLAGS_MSDU_DONE, RX_ATTENTION_FLAGS_MGMT_TYPE, HTT_RX_DESC_ALIGN,
        sizeof(struct htt_rx_in_ord_msdu_desc_ext), HTT_RX_IN_ORD_IND_INFO_OFFLOAD_MASK,
    };
    hex("htt-layout", layout, sizeof(layout));
    /* ath10k_htt_tx_64's TX_FRM layout and flags for a native-wifi frame. */
    unsigned tx[] = {
        HTT_H2T_MSG_TYPE_TX_FRM, sizeof(struct htt_cmd_hdr) + sizeof(struct htt_data_tx_desc_64),
        offsetof(struct htt_data_tx_desc_64, flags1), offsetof(struct htt_data_tx_desc_64, len),
        offsetof(struct htt_data_tx_desc_64, id), offsetof(struct htt_data_tx_desc_64, frags_paddr),
        offsetof(struct htt_data_tx_desc_64, peerid), sizeof(struct htt_msdu_ext_desc_64),
        offsetof(struct htt_msdu_ext_desc_64, frags), sizeof(struct htt_data_tx_desc_frag),
        HTT_DATA_TX_DESC_FLAGS0_MAC_HDR_PRESENT, HTT_DATA_TX_DESC_FLAGS0_NO_ENCRYPT, HTT_DATA_TX_DESC_FLAGS0_PKT_TYPE_LSB,
        HTT_DATA_TX_DESC_FLAGS1_EXT_TID_LSB, HTT_DATA_TX_DESC_FLAGS1_POSTPONED, HTT_DATA_TX_EXT_TID_NON_QOS_MCAST_BCAST,
        HTT_INVALID_PEERID,
    };
    hex("htt-tx-layout", tx, sizeof(tx));
}
