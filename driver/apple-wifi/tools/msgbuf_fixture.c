/* Independent wire bytes from pinned C definitions; no hardware execution. */
#include "upstream-msgbuf.h"
#include <stdio.h>
#include <string.h>
static void hex(const char *name, const void *data, size_t size) {
    const unsigned char *p = data;
    printf("%s ", name);
    for (size_t i = 0; i < size; i++) printf("%02x", p[i]);
    putchar('\n');
}
static void put32(unsigned char *p, size_t at, u32 n) { memcpy(p + at, &n, sizeof(n)); }
int main(void) {
    printf("layout %zu %zu %zu %zu %zu %zu\n", sizeof(struct brcmf_pcie_dhi_ringinfo),
        offsetof(struct brcmf_pcie_dhi_ringinfo, max_flowrings),
        offsetof(struct brcmf_pcie_dhi_ringinfo, max_submissionrings),
        offsetof(struct brcmf_pcie_dhi_ringinfo, max_completionrings),
        sizeof(struct msgbuf_rx_ioctl_resp_or_event), sizeof(struct msgbuf_rx_event));
    for (unsigned v = 5; v <= 7; v++) {
        unsigned char shared[112] = {0};
        put32(shared, BRCMF_SHARED_FLAGS_OFFSET, v | 0x2000000);
        put32(shared, BRCMF_SHARED_HTOD_MB_DATA_ADDR_OFFSET, 0x740100);
        put32(shared, BRCMF_SHARED_DTOH_MB_DATA_ADDR_OFFSET, 0x740104);
        put32(shared, BRCMF_SHARED_RING_INFO_ADDR_OFFSET, 0x740200);
        put32(shared, BRCMF_SHARED_FLAGS2_OFFSET, 0x12345678);
        put32(shared, BRCMF_SHARED_FLAGS3_OFFSET, 0x87654321);
        char name[32]; snprintf(name, sizeof(name), "shared%u", v); hex(name, shared, sizeof(shared));
        struct brcmf_pcie_dhi_ringinfo info = {0};
        info.ringmem = 0x740300; info.h2d_w_idx_ptr = 0x740400; info.h2d_r_idx_ptr = 0x740500;
        info.d2h_w_idx_ptr = 0x740600; info.d2h_r_idx_ptr = 0x740700;
        info.max_flowrings = v == 5 ? 6 : 4; info.max_submissionrings = 6; info.max_completionrings = 3;
        snprintf(name, sizeof(name), "rings%u", v); hex(name, &info, sizeof(info));
    }
    struct msgbuf_rx_ioctl_resp_or_event post = {0};
    post.msg.msgtype = MSGBUF_TYPE_EVENT_BUF_POST; post.msg.request_id = NR_RX_PKTIDS - 1; post.host_buf_len = BRCMF_MSGBUF_MAX_CTL_PKT_SIZE;
    hex("eventpost", &post, sizeof(post));
    post.msg.msgtype = MSGBUF_TYPE_IOCTLRESP_BUF_POST; post.msg.request_id = 0;
    hex("ioctlpost", &post, sizeof(post));
    struct msgbuf_rx_event event = {0};
    event.msg.msgtype = MSGBUF_TYPE_WL_EVENT; event.msg.ifidx = 2; event.msg.flags = 0xa5; event.msg.request_id = 2047;
    event.compl_hdr.status = (uint16_t)-16; event.compl_hdr.flow_ring_id = 0x5678;
    event.event_data_len = 48; event.seqnum = 0x1234;
    hex("eventreply", &event, sizeof(event));
    struct msgbuf_ioctl_resp_hdr ioctl = {0};
    ioctl.msg.msgtype = MSGBUF_TYPE_IOCTL_CMPLT; ioctl.msg.ifidx = 2; ioctl.msg.request_id = 0;
    ioctl.resp_len = 8192; ioctl.trans_id = 0x2345; ioctl.cmd = 262;
    hex("ioctlreply", &ioctl, sizeof(ioctl));
    const u16 depth[] = {BRCMF_H2D_MSGRING_CONTROL_SUBMIT_MAX_ITEM, BRCMF_H2D_MSGRING_RXPOST_SUBMIT_MAX_ITEM,
        BRCMF_D2H_MSGRING_CONTROL_COMPLETE_MAX_ITEM, BRCMF_D2H_MSGRING_TX_COMPLETE_MAX_ITEM, BRCMF_D2H_MSGRING_RX_COMPLETE_MAX_ITEM};
    const u16 item[] = {BRCMF_H2D_MSGRING_CONTROL_SUBMIT_ITEMSIZE, BRCMF_H2D_MSGRING_RXPOST_SUBMIT_ITEMSIZE,
        BRCMF_D2H_MSGRING_CONTROL_COMPLETE_ITEMSIZE, BRCMF_D2H_MSGRING_TX_COMPLETE_ITEMSIZE, BRCMF_D2H_MSGRING_RX_COMPLETE_ITEMSIZE};
    const u16 old[] = {BRCMF_H2D_MSGRING_CONTROL_SUBMIT_ITEMSIZE, BRCMF_H2D_MSGRING_RXPOST_SUBMIT_ITEMSIZE,
        BRCMF_D2H_MSGRING_CONTROL_COMPLETE_ITEMSIZE, BRCMF_D2H_MSGRING_TX_COMPLETE_ITEMSIZE_PRE_V7, BRCMF_D2H_MSGRING_RX_COMPLETE_ITEMSIZE_PRE_V7};
    for (unsigned v = 5; v <= 7; v++) for (unsigned id = 0; id < 5; id++) {
        unsigned char descriptor[BRCMF_RING_MEM_SZ] = {0};
        memcpy(descriptor+BRCMF_RING_MAX_ITEM_OFFSET, &depth[id], 2);
        memcpy(descriptor+BRCMF_RING_LEN_ITEMS_OFFSET, &(v < 7 ? old : item)[id], 2);
        char name[32]; snprintf(name,sizeof(name),"descriptor%u_%u",v,id); hex(name,descriptor,sizeof(descriptor));
    }
    unsigned char ring[64*40];
    for (u16 r = 0; r < 64; r++) for (u16 w = 0; w < 64; w++) for (u16 n = 1; n <= 64; n *= 8) {
        struct brcmf_commonring cr = {0}; cr.r_ptr=r; cr.w_ptr=w; cr.depth=64; cr.item_len=40; cr.buf_addr=ring;
        u16 readable=0, allocated=0;
        void *readptr=brcmf_commonring_get_read_ptr(&cr,&readable);
        void *writeptr=brcmf_commonring_reserve_for_write_multiple(&cr,n,&allocated);
        printf("cursor %u %u %u %u %u %u %ld %ld\n", r,w,n,readable,allocated,cr.w_ptr,
            readptr ? (long)((unsigned char *)readptr-ring) : -1L,
            writeptr ? (long)((unsigned char *)writeptr-ring) : -1L);
    }
    return 0;
}
