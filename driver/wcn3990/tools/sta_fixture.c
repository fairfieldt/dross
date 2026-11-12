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
    /* ath10k_bss_assoc's peer assoc for a non-HT 5 GHz AP with an RSN IE:
     * h_basic (AUTH, listen interval 1 for a STA, one stream, the association
     * response capability), h_crypto (NEED_PTK_4_WAY), h_rates (11a rates as
     * ath10k_mac_bitrate_to_rate gives them), h_phymode (MODE_11A). */
    static struct wmi_peer_assoc_complete_arg pa;
    memcpy(pa.addr, ap, 6);
    pa.vdev_id = 0;
    pa.peer_aid = 22;
    pa.peer_flags = WMI_TLV_PEER_AUTH | WMI_TLV_PEER_NEED_PTK_4_WAY;
    pa.peer_caps = 0x1011;
    pa.peer_listen_intval = 1;
    pa.peer_num_spatial_streams = 1;
    pa.peer_phymode = MODE_11A;
    const u8 rates[] = {12, 18, 24, 36, 48, 72, 96, 108};
    pa.peer_legacy_rates.num_rates = sizeof(rates);
    memcpy(pa.peer_legacy_rates.rates, rates, sizeof(rates));
    out("sta-peer-assoc", ath10k_wmi_tlv_op_gen_peer_assoc(&ar, &pa));
    out("sta-vdev-up", ath10k_wmi_tlv_op_gen_vdev_up(&ar, 0, 22, ap));
    out("sta-authorize", ath10k_wmi_tlv_op_gen_peer_set_param(&ar, 0, ap, WMI_TLV_PEER_AUTHORIZE, 1));
    static const u8 key[16] = {0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f};
    struct wmi_vdev_install_key_arg k = {.vdev_id = 0, .key_idx = 0, .key_len = 16, .key_data = key,
                                         .key_flags = WMI_KEY_PAIRWISE, .macaddr = ap,
                                         .key_cipher = sta_key_cipher[WMI_CIPHER_AES_CCM]};
    out("sta-key-pairwise", ath10k_wmi_tlv_op_gen_vdev_install_key(&ar, &k));
    k.key_idx = 1;
    k.key_flags = WMI_KEY_GROUP;
    out("sta-key-group", ath10k_wmi_tlv_op_gen_vdev_install_key(&ar, &k));
    unsigned ids2[] = {
        WMI_TLV_PEER_ASSOC_CMDID, WMI_TLV_VDEV_UP_CMDID, WMI_TLV_VDEV_INSTALL_KEY_CMDID, WMI_TLV_PEER_SET_PARAM_CMDID,
        WMI_TLV_VDEV_INSTALL_KEY_COMPLETE_EVENTID, WMI_TLV_PEER_ASSOC_CONF_EVENTID, WMI_TLV_PEER_QOS,
    };
    hex("sta-ids2", ids2, sizeof(ids2));
    /* ath10k_add_interface (STA): rx wake policy WAKE, tx wake threshold
     * ALWAYS, PS-poll count NO_MAX; ath10k_mac_vif_setup_ps with power save
     * off; ath10k_bss_assoc's dummy_var poke after vdev up. */
    out("sta-ps-rx-wake", ath10k_wmi_tlv_op_gen_set_sta_ps(&ar, 0, WMI_STA_PS_PARAM_RX_WAKE_POLICY, WMI_STA_PS_RX_WAKE_POLICY_WAKE));
    out("sta-ps-tx-wake", ath10k_wmi_tlv_op_gen_set_sta_ps(&ar, 0, WMI_STA_PS_PARAM_TX_WAKE_THRESHOLD, WMI_STA_PS_TX_WAKE_THRESHOLD_ALWAYS));
    out("sta-ps-pspoll", ath10k_wmi_tlv_op_gen_set_sta_ps(&ar, 0, WMI_STA_PS_PARAM_PSPOLL_COUNT, WMI_STA_PS_PSPOLL_COUNT_NO_MAX));
    out("sta-ps-off", ath10k_wmi_tlv_op_gen_set_psmode(&ar, 0, WMI_STA_PS_MODE_DISABLED));
    out("sta-dummy-var", ath10k_wmi_tlv_op_gen_peer_set_param(&ar, 0, ap, WMI_TLV_PEER_DUMMY_VAR, 1));
    unsigned ids3[] = {WMI_TLV_STA_POWERSAVE_MODE_CMDID, WMI_TLV_STA_POWERSAVE_PARAM_CMDID};
    hex("sta-ids3", ids3, sizeof(ids3));
}
