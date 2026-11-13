/* The actual ath10k WMI-TLV scan start-up generators: pdev regdomain, scan
 * channel list (with ath10k_wmi_put_wmi_channel), vdev create and start scan
 * (ath10k_wmi_start_scan_init defaults, a passive request as ath10k_hw_scan
 * builds it when no SSID is given), plus the IDs and layouts the host parses. */
#include <stdio.h>
#include "scan-source.h"
static void hex(const char *name, const void *p, size_t n) {
    printf("%s ", name);
    for (size_t i = 0; i < n; i++) printf("%02x", ((const unsigned char *)p)[i]);
    puts("");
}
static void out(const char *name, struct sk_buff *skb) { hex(name, skb->data, skb->len); }
void scan_vectors(void) {
    static struct wiphy wiphy;
    static struct ieee80211_hw hw = {.wiphy = &wiphy};
    static struct ath10k ar = {.hw = &hw};
    out("wmi-set-rd", ath10k_wmi_tlv_op_gen_pdev_set_rd(&ar, 0x3a, 0x3a, 0x3a, 0x10, 0x30, WMI_UNINIT_DFS_DOMAIN));
    struct wmi_channel_arg ch[3] = {
        {.freq = 2412, .band_center_freq1 = 2412, .allow_ht = 1, .allow_vht = 1, .allow_ibss = 1, .ht40plus = 1,
         .max_power = 40, .max_reg_power = 40, .mode = MODE_11G},
        {.freq = 2467, .band_center_freq1 = 2467, .passive = 1, .allow_ht = 1, .allow_vht = 1,
         .max_power = 40, .max_reg_power = 40, .mode = MODE_11G},
        {.freq = 5260, .band_center_freq1 = 5260, .passive = 1, .chan_radar = 1, .allow_ht = 1, .allow_vht = 1,
         .ht40plus = 1, .max_power = 40, .max_reg_power = 40, .max_antenna_gain = 3, .mode = MODE_11A},
    };
    struct wmi_scan_chan_list_arg list = {.n_channels = 3, .channels = ch};
    out("wmi-chan-list", ath10k_wmi_tlv_op_gen_scan_chan_list(&ar, &list));
    const u8 mac[6] = {0x02, 0x11, 0x22, 0x33, 0x44, 0x55};
    out("wmi-vdev-create", ath10k_wmi_tlv_op_gen_vdev_create(&ar, 0, WMI_VDEV_TYPE_STA, WMI_VDEV_SUBTYPE_NONE, mac));
    static struct wmi_start_scan_arg arg;
    memset(&arg, 0, sizeof(arg));
    ath10k_wmi_start_scan_init(&ar, &arg);
    arg.vdev_id = 0;
    arg.scan_id = ATH10K_SCAN_ID;
    arg.scan_ctrl_flags |= WMI_SCAN_FLAG_PASSIVE;
    arg.n_channels = 3;
    arg.channels[0] = 2412;
    arg.channels[1] = 2467;
    arg.channels[2] = 5260;
    out("wmi-start-scan", ath10k_wmi_tlv_op_gen_start_scan(&ar, &arg));
    unsigned constants[] = {
        WMI_TLV_PDEV_SET_REGDOMAIN_CMDID, WMI_TLV_SCAN_CHAN_LIST_CMDID, WMI_TLV_VDEV_CREATE_CMDID,
        WMI_TLV_START_SCAN_CMDID, WMI_TLV_SCAN_EVENTID, WMI_TLV_MGMT_RX_EVENTID,
        WMI_TLV_TAG_STRUCT_SCAN_EVENT, WMI_TLV_TAG_STRUCT_MGMT_RX_HDR, WMI_TLV_TAG_ARRAY_BYTE,
        WMI_SCAN_EVENT_STARTED, WMI_SCAN_EVENT_COMPLETED, WMI_SCAN_EVENT_START_FAILED,
        WMI_SCAN_EVENT_FOREIGN_CHANNEL, WMI_SCAN_EVENT_DEQUEUED,
        sizeof(struct wmi_scan_event), sizeof(struct wmi_tlv_mgmt_rx_ev), WMI_TLV_MGMT_RX_NUM_RSSI,
        (unsigned)ATH10K_DEFAULT_NOISE_FLOOR, WMI_VDEV_TYPE_STA, MODE_11A, MODE_11G,
    };
    hex("wmi-scan-constants", constants, sizeof(constants));
    out("wmi-pdev-set-param", ath10k_wmi_tlv_op_gen_pdev_set_param(&ar, WMI_TLV_PDEV_PARAM_RX_CHAIN_MASK, 3));
    unsigned start[] = {
        WMI_TLV_PDEV_SET_PARAM_CMDID, WMI_TLV_CHAN_INFO_EVENTID, WMI_TLV_TAG_STRUCT_CHAN_INFO_EVENT,
        sizeof(struct wmi_tlv_chan_info_event),
        WMI_TLV_PDEV_PARAM_PMF_QOS, WMI_TLV_PDEV_PARAM_DYNAMIC_BW, WMI_TLV_PDEV_PARAM_BURST_ENABLE,
        WMI_TLV_PDEV_PARAM_IDLE_PS_CONFIG, WMI_TLV_PDEV_PARAM_TX_CHAIN_MASK, WMI_TLV_PDEV_PARAM_RX_CHAIN_MASK,
        WMI_TLV_PDEV_PARAM_ARP_AC_OVERRIDE, WMI_TLV_PDEV_PARAM_ANI_ENABLE,
        WMI_TLV_SERVICE_BURST, WMI_MAX_SPATIAL_STREAM,
        HTT_H2T_MSG_TYPE_VERSION_REQ, HTT_TLV_T2H_MSG_TYPE_VERSION_CONF,
    };
    hex("wmi-start-constants", start, sizeof(start));
}
