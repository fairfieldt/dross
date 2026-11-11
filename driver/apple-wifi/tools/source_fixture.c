/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Compile exact extracted pinned upstream structs, never a Rust layout mirror. */
#include <stdio.h>
#include <string.h>
#include "upstream-layout.h"

static void output(const char *name, const void *bytes, size_t length) {
    printf("%s ", name);
    for (size_t i = 0; i < length; ++i) printf("%02x", ((const unsigned char *)bytes)[i]);
    putchar('\n');
}
int main(void) {
    struct msgbuf_ioctl_req_hdr req = {0};
    req.msg.msgtype = MSGBUF_TYPE_IOCTLPTR_REQ; req.msg.ifidx = 2; req.msg.request_id = BRCMF_IOCTL_REQ_PKTID;
    req.cmd = BRCMF_C_GET_VAR; req.trans_id = 0x2345; req.input_buf_len = 8; req.output_buf_len = BRCMF_DCMD_MAXLEN;
    req.req_buf_addr.low_addr = 0x00004000; req.req_buf_addr.high_addr = 0x12345678;
    output("ioctl", &req, sizeof(req));
    struct msgbuf_ioctl_resp_hdr reply = {0};
    reply.msg.msgtype = MSGBUF_TYPE_IOCTL_CMPLT; reply.msg.ifidx = 2; reply.msg.request_id = 0x44556677;
    reply.compl_hdr.status = (uint16_t)-16; reply.resp_len = 4; reply.trans_id = 0x2345; reply.cmd = BRCMF_C_GET_VAR;
    output("reply", &reply, sizeof(reply));
    struct brcmf_event_msg_be event = {0};
    event.version = BE16(2); event.event_type = BE32(BRCMF_E_PSK_SUP); event.status = BE32(BRCMF_E_STATUS_FWSUP_COMPLETED);
    memcpy(event.addr, (u8[]){2,3,4,5,6,7}, 6); memcpy(event.ifname, "wl0", 3);
    event.ifidx = 2; event.bsscfgidx = 3;
    output("event", &event, sizeof(event));
    for (unsigned version = 1; version <= 4; ++version) {
        struct brcmf_escan_params_le p = {0};
        p.version = version; p.action = WL_ESCAN_ACTION_START; p.sync_id = 0x2345;
        size_t bytes = 0;
#define SCAN(F, V) do { \
        memset(p.F.bssid, 255, 6); p.F.bss_type = DOT11_BSSTYPE_ANY; p.F.scan_type = BRCMF_SCANTYPE_PASSIVE; \
        p.F.nprobes = p.F.active_time = p.F.passive_time = p.F.home_time = (uint32_t)-1; \
        bytes = offsetof(struct brcmf_escan_params_le, F) + sizeof(p.F); \
        } while (0)
        switch(version) {
        case 1: SCAN(params_le,1); break;
        case 2: SCAN(params_v2_le,2); p.params_v2_le.version=2; p.params_v2_le.length=sizeof(p.params_v2_le); break;
        case 3: SCAN(params_v3_le,3); p.params_v3_le.version=3; p.params_v3_le.length=sizeof(p.params_v3_le); break;
        case 4: SCAN(params_v4_le,4); p.params_v4_le.version=4; p.params_v4_le.length=sizeof(p.params_v4_le); break;
        }
        char name[20]; snprintf(name,sizeof(name),"scan%u",version); output(name,&p,bytes);
    }
    struct brcmf_wsec_pmk_le pmk = {0};
    pmk.key_len=32; for(unsigned i=0;i<32;i++) pmk.key[i]=i;
    output("pmk",&pmk,sizeof(pmk));
    const unsigned char rsn[] = {48,20,1,0,0,15,172,4,1,0,0,15,172,4,1,0,0,15,172,2,0,0};
    unsigned char storage[12+sizeof(struct brcmf_bss_info_le)+sizeof(rsn)]={0};
    struct brcmf_escan_result_le *result=(void *)storage;
    result->buflen=sizeof(storage); result->version=1; result->sync_id=0x2345; result->bss_count=1;
    struct brcmf_bss_info_le *bss=&result->bss_info_le;
    bss->version=109; bss->length=sizeof(*bss)+sizeof(rsn);
    memcpy(bss->BSSID,(u8[]){2,3,4,5,6,7},6); bss->beacon_period=100;
    bss->capability=0x11; bss->SSID_len=4; memcpy(bss->SSID,"test",4);
    bss->rateset.count=1; bss->rateset.rates[0]=12;
    bss->chanspec=0xe32a; bss->ctl_ch=48; bss->RSSI=(uint16_t)-42;
    bss->ie_offset=sizeof(*bss); bss->ie_length=sizeof(rsn);
    memcpy((u8 *)bss+sizeof(*bss),rsn,sizeof(rsn));
    output("bss",storage,sizeof(storage));
    printf("layout %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %u %u\n",
        sizeof(struct msgbuf_ioctl_req_hdr),sizeof(struct msgbuf_ioctl_resp_hdr),sizeof(event),
        offsetof(struct brcmf_bss_info_le,RSSI),offsetof(struct brcmf_bss_info_le,ctl_ch),
        offsetof(struct brcmf_bss_info_le,ie_offset),offsetof(struct brcmf_bss_info_le,ie_length),
        offsetof(struct brcmf_bss_info_le,SNR),sizeof(struct brcmf_bss_info_le),sizeof(pmk),
        BRCM_CC_4387_CHIP_ID,BRCM_PCIE_4387_DEVICE_ID);
    return 0;
}
