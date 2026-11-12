/* The actual ath10k WMI-TLV station generators up to association: the vdev
 * parameters ath10k_add_interface sets (def_keyid 0, tx_encap_type native
 * wifi), vdev start as ath10k_vdev_start_restart fills it for a STA on a
 * 20 MHz 5 GHz channel, peer create for the AP and management TX of an
 * open-system authentication frame; plus the IDs and layouts the host parses. */
#include <stdio.h>
#include "sta-source.h"
static void hex(const char *name, const void *p, size_t n) {
    printf("%s ", name);
    for (size_t i = 0; i < n; i++) printf("%02x", ((const unsigned char *)p)[i]);
    puts("");
}
static void out(const char *name, struct sk_buff *skb) { hex(name, skb->data, skb->len); }
void sta_vectors(void) {
    static struct wiphy wiphy;
    static struct ieee80211_hw hw = {.wiphy = &wiphy};
    static struct ath10k ar = {.hw = &hw};
    out("sta-def-keyid", ath10k_wmi_tlv_op_gen_vdev_set_param(&ar, 0, WMI_TLV_VDEV_PARAM_DEF_KEYID, 0));
    out("sta-tx-encap", ath10k_wmi_tlv_op_gen_vdev_set_param(&ar, 0, WMI_TLV_VDEV_PARAM_TX_ENCAP_TYPE, 1));
    static struct wmi_vdev_start_request_arg arg;
    arg.vdev_id = 0;
    arg.bcn_intval = 100;
    arg.dtim_period = 0;
    arg.channel.freq = 5240;
    arg.channel.band_center_freq1 = 5240;
    arg.channel.mode = MODE_11A;
    arg.channel.min_power = 0;
    arg.channel.max_power = 40;
    arg.channel.max_reg_power = 40;
    arg.channel.max_antenna_gain = 0;
    out("sta-vdev-start", ath10k_wmi_tlv_op_gen_vdev_start(&ar, &arg, false));
    const u8 ap[6] = {0x7e, 0x11, 0x22, 0x33, 0x44, 0x55};
    out("sta-peer-create", ath10k_wmi_tlv_op_gen_peer_create(&ar, 0, ap, WMI_PEER_TYPE_DEFAULT));
    /* Open-system authentication, 30 bytes, in a zeroed buffer. */
    static unsigned char frame[128] = {0xb0, 0, 0, 0, 0x7e, 0x11, 0x22, 0x33, 0x44, 0x55, 0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
                                       0x7e, 0x11, 0x22, 0x33, 0x44, 0x55, 0, 0, 0, 0, 1, 0, 0, 0};
    static struct ieee80211_vif vif;
    ((struct ath10k_vif *)vif.drv_priv)->vdev_id = 0;
    static struct sta_skb msdu = {.data = frame, .len = 30};
    ATH10K_SKB_CB(&msdu)->vif = &vif;
    sta_next_desc = 7;
    out("sta-mgmt-tx", ath10k_wmi_tlv_op_gen_mgmt_tx_send(&ar, &msdu, 0x13000000));
    unsigned ids[] = {
        WMI_TLV_VDEV_START_REQUEST_CMDID, WMI_TLV_VDEV_SET_PARAM_CMDID, WMI_TLV_PEER_CREATE_CMDID, WMI_TLV_MGMT_TX_SEND_CMD,
        WMI_TLV_VDEV_START_RESP_EVENTID, WMI_TLV_VDEV_STOPPED_EVENTID, WMI_TLV_PEER_STA_KICKOUT_EVENTID,
        WMI_TLV_MGMT_TX_COMPLETION_EVENTID, WMI_TLV_TAG_STRUCT_VDEV_START_RESPONSE_EVENT, WMI_TLV_TAG_STRUCT_MGMT_TX_COMPL_EVENT,
        WMI_TLV_VDEV_PARAM_BEACON_INTERVAL, WMI_TLV_VDEV_PARAM_DEF_KEYID, WMI_TLV_VDEV_PARAM_TX_ENCAP_TYPE,
        HTT_TLV_T2H_MSG_TYPE_PEER_MAP, offsetof(struct htt_rx_peer_map, peer_id), offsetof(struct htt_rx_peer_map, addr),
        sizeof(struct wmi_tlv_mgmt_tx_compl_ev), WMI_TLV_MGMT_TX_FRAME_MAX_LEN,
    };
    hex("sta-ids", ids, sizeof(ids));
}
