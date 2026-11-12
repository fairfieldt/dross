/* Uses the pinned Linux encoder and real ath10k element tables. */
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <linux/soc/qcom/qmi.h>
#include "qmi_wlfw_v01.h"
void *qmi_encode_message(int,unsigned int,size_t *,unsigned int,const struct qmi_elem_info *,const void *);
static void vector(const char *name, int type, unsigned id, const struct qmi_elem_info *ei, const void *record) {
    size_t n = 65535;
    unsigned char *p = qmi_encode_message(type,id,&n,0x1234,ei,record);
    if ((uintptr_t)p >= (uintptr_t)-4095) exit(2);
    printf("%s ",name);
    for (size_t i=0;i<n;i++) printf("%02x",p[i]);
    puts(""); free(p);
}
void transport_vectors(void);
void ce_vectors(void);
void wmi_vectors(void);
void scan_vectors(void);
void regd_vectors(void);
void htt_vectors(void);
void sta_vectors(void);
void snoc_vectors(void (*)(const char *,int,unsigned,const struct qmi_elem_info *,const void *));
int main(void) {
    transport_vectors();
    ce_vectors();
    snoc_vectors(vector);
    wmi_vectors();
    scan_vectors();
    regd_vectors();
    htt_vectors();
    sta_vectors();
    struct wlfw_ind_register_req_msg_v01 ind = {0};
    ind.fw_ready_enable_valid=ind.fw_ready_enable=1;
    ind.msa_ready_enable_valid=ind.msa_ready_enable=1;
    ind.client_id_valid=1;ind.client_id=0x4b4e454c;
    vector("indications",QMI_REQUEST,QMI_WLFW_IND_REGISTER_REQ_V01,wlfw_ind_register_req_msg_v01_ei,&ind);
    struct wlfw_host_cap_req_msg_v01 host={0};host.daemon_support_valid=1;
    vector("host-cap-8bit",QMI_REQUEST,QMI_WLFW_HOST_CAP_REQ_V01,wlfw_host_cap_8bit_req_msg_v01_ei,&host);
    struct wlfw_msa_info_req_msg_v01 msa={.msa_addr=0x8df00000,.size=0x100000};
    vector("msa-info",QMI_REQUEST,QMI_WLFW_MSA_INFO_REQ_V01,wlfw_msa_info_req_msg_v01_ei,&msa);
    vector("msa-ready",QMI_REQUEST,QMI_WLFW_MSA_READY_REQ_V01,wlfw_msa_ready_req_msg_v01_ei,NULL);
    vector("capabilities",QMI_REQUEST,QMI_WLFW_CAP_REQ_V01,wlfw_cap_req_msg_v01_ei,NULL);
    struct wlfw_wlan_mode_req_msg_v01 mode={.mode=QMI_WLFW_MISSION_V01,.hw_debug_valid=1};
    vector("mission",QMI_REQUEST,QMI_WLFW_WLAN_MODE_REQ_V01,wlfw_wlan_mode_req_msg_v01_ei,&mode);
    mode.mode=QMI_WLFW_OFF_V01;
    vector("off",QMI_REQUEST,QMI_WLFW_WLAN_MODE_REQ_V01,wlfw_wlan_mode_req_msg_v01_ei,&mode);
    struct wlfw_bdf_download_req_msg_v01 board={0};
    board.valid=board.file_id_valid=board.total_size_valid=board.seg_id_valid=board.data_valid=board.end_valid=1;
    board.total_size=6149;board.data_len=6144;
    for(unsigned i=0;i<6144;i++)board.data[i]=(unsigned char)i;
    vector("board-first",QMI_REQUEST,QMI_WLFW_BDF_DOWNLOAD_REQ_V01,wlfw_bdf_download_req_msg_v01_ei,&board);
    board.seg_id=1;board.data_len=5;board.end=1;
    vector("board-last",QMI_REQUEST,QMI_WLFW_BDF_DOWNLOAD_REQ_V01,wlfw_bdf_download_req_msg_v01_ei,&board);
    struct wlfw_msa_info_resp_msg_v01 mr={0};mr.mem_region_info_len=2;
    mr.mem_region_info[0].region_addr=0x8df00000;mr.mem_region_info[0].size=0x80000;mr.mem_region_info[0].secure_flag=1;
    mr.mem_region_info[1].region_addr=0x8df80000;mr.mem_region_info[1].size=0x80000;
    vector("msa-response",QMI_RESPONSE,QMI_WLFW_MSA_INFO_RESP_V01,wlfw_msa_info_resp_msg_v01_ei,&mr);
    struct wlfw_cap_resp_msg_v01 cap={0};
    cap.chip_info_valid=cap.board_info_valid=cap.soc_info_valid=cap.fw_build_id_valid=1;
    cap.chip_info.chip_id=0x3990;cap.chip_info.chip_family=1;cap.board_info.board_id=0x123;cap.soc_info.soc_id=0x845;
    snprintf(cap.fw_build_id,sizeof(cap.fw_build_id),"source-fixture");
    vector("cap-response",QMI_RESPONSE,QMI_WLFW_CAP_RESP_V01,wlfw_cap_resp_msg_v01_ei,&cap);
    struct wlfw_ind_register_resp_msg_v01 ir={0};ir.fw_status_valid=1;ir.fw_status=6;
    vector("ind-response",QMI_RESPONSE,QMI_WLFW_IND_REGISTER_RESP_V01,wlfw_ind_register_resp_msg_v01_ei,&ir);
    struct wlfw_wlan_cfg_req_msg_v01 cfg={0};cfg.tgt_cfg_valid=cfg.svc_cfg_valid=cfg.shadow_reg_valid=1;
    cfg.tgt_cfg_len=2;cfg.tgt_cfg[0]=(struct wlfw_ce_tgt_pipe_cfg_s_v01){.pipe_num=0,.pipe_dir=QMI_WLFW_PIPEDIR_OUT_V01,.nentries=32,.nbytes_max=2048};
    cfg.tgt_cfg[1]=(struct wlfw_ce_tgt_pipe_cfg_s_v01){.pipe_num=2,.pipe_dir=QMI_WLFW_PIPEDIR_IN_V01,.nentries=64,.nbytes_max=2048};
    cfg.svc_cfg_len=2;cfg.svc_cfg[0]=(struct wlfw_ce_svc_pipe_cfg_s_v01){.service_id=0x100,.pipe_dir=QMI_WLFW_PIPEDIR_OUT_V01,.pipe_num=0};
    cfg.svc_cfg[1]=(struct wlfw_ce_svc_pipe_cfg_s_v01){.service_id=0x100,.pipe_dir=QMI_WLFW_PIPEDIR_IN_V01,.pipe_num=2};
    cfg.shadow_reg_len=2;cfg.shadow_reg[0]=(struct wlfw_shadow_reg_cfg_s_v01){.id=0,.offset=0x3c};cfg.shadow_reg[1]=(struct wlfw_shadow_reg_cfg_s_v01){.id=2,.offset=0x40};
    vector("wlan-config",QMI_REQUEST,QMI_WLFW_WLAN_CFG_REQ_V01,wlfw_wlan_cfg_req_msg_v01_ei,&cfg);
    return 0;
}
