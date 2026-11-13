/* The actual snoc.c WLAN configuration tables, copied into the WLFW request the
 * way ath10k_snoc_wlan_enable and ath10k_qmi_cfg_send_sync_msg copy them. */
#include <linux/soc/qcom/qmi.h>
#include "snoc-source.h"
#include "qmi_wlfw_v01.h"
#define ARRAY_SIZE(a) (sizeof(a)/sizeof((a)[0]))
void snoc_vectors(void (*vector)(const char *,int,unsigned,const struct qmi_elem_info *,const void *)) {
    struct ath10k_tgt_pipe_cfg tgt_cfg[ARRAY_SIZE(target_ce_config_wlan)];
    for (unsigned i=0;i<ARRAY_SIZE(target_ce_config_wlan);i++) {
        tgt_cfg[i].pipe_num=target_ce_config_wlan[i].pipenum;
        tgt_cfg[i].pipe_dir=target_ce_config_wlan[i].pipedir;
        tgt_cfg[i].nentries=target_ce_config_wlan[i].nentries;
        tgt_cfg[i].nbytes_max=target_ce_config_wlan[i].nbytes_max;
        tgt_cfg[i].flags=target_ce_config_wlan[i].flags;
        tgt_cfg[i].reserved=0;
    }
    unsigned num_tgt=sizeof(target_ce_config_wlan)/sizeof(struct ath10k_tgt_pipe_cfg);
    unsigned num_svc=sizeof(target_service_to_ce_map_wlan)/sizeof(struct ath10k_svc_pipe_cfg);
    const struct ath10k_svc_pipe_cfg *svc=(const void *)target_service_to_ce_map_wlan;
    unsigned num_shadow=ARRAY_SIZE(target_shadow_reg_cfg_map);
    static struct wlfw_wlan_cfg_req_msg_v01 req;
    req.host_version_valid=0;
    req.tgt_cfg_valid=1;
    req.tgt_cfg_len=num_tgt>QMI_WLFW_MAX_NUM_CE_V01?QMI_WLFW_MAX_NUM_CE_V01:num_tgt;
    for (unsigned i=0;i<req.tgt_cfg_len;i++) {
        req.tgt_cfg[i].pipe_num=tgt_cfg[i].pipe_num;
        req.tgt_cfg[i].pipe_dir=tgt_cfg[i].pipe_dir;
        req.tgt_cfg[i].nentries=tgt_cfg[i].nentries;
        req.tgt_cfg[i].nbytes_max=tgt_cfg[i].nbytes_max;
        req.tgt_cfg[i].flags=tgt_cfg[i].flags;
    }
    req.svc_cfg_valid=1;
    req.svc_cfg_len=num_svc>QMI_WLFW_MAX_NUM_SVC_V01?QMI_WLFW_MAX_NUM_SVC_V01:num_svc;
    for (unsigned i=0;i<req.svc_cfg_len;i++) {
        req.svc_cfg[i].service_id=svc[i].service_id;
        req.svc_cfg[i].pipe_dir=svc[i].pipe_dir;
        req.svc_cfg[i].pipe_num=svc[i].pipe_num;
    }
    req.shadow_reg_valid=1;
    req.shadow_reg_len=num_shadow>QMI_WLFW_MAX_NUM_SHADOW_REG_V01?QMI_WLFW_MAX_NUM_SHADOW_REG_V01:num_shadow;
    memcpy(req.shadow_reg,target_shadow_reg_cfg_map,sizeof(struct wlfw_shadow_reg_cfg_s_v01)*req.shadow_reg_len);
    vector("wlan-config-snoc",QMI_REQUEST,QMI_WLFW_WLAN_CFG_REQ_V01,wlfw_wlan_cfg_req_msg_v01_ei,&req);
}
