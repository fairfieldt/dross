/* Primary-source layouts and FIFO routines are injected by check-source.py. */
#include "transport-source.h"
static void hex(const char *name,const void *ptr,size_t size) {
    const unsigned char *p=ptr;printf("%s ",name);for(size_t i=0;i<size;i++)printf("%02x",p[i]);puts("");
}
static unsigned char shared[65536];
static void add_item(struct smem_partition_header *part,unsigned item,unsigned size) {
    struct smem_private_entry *p=(void *)part+part->offset_free_uncached;
    p->canary=SMEM_PRIVATE_CANARY;p->item=item;p->size=ALIGN(size,8);p->padding_data=p->size-size;
    part->offset_free_uncached+=sizeof(*p)+p->size;
}
void transport_vectors(void) {
    unsigned char qrtr1[36]={0};struct qrtr_hdr_v1 *q1=(void *)qrtr1;
    q1->version=QRTR_PROTO_VER_1;q1->type=1;q1->src_node_id=3;q1->src_port_id=0xfffffffe;q1->dst_node_id=1;q1->dst_port_id=0xfffffffe;q1->size=3;q1->confirm_rx=1;memcpy(qrtr1+sizeof(*q1),"abc",3);hex("qrtr-v1",qrtr1,sizeof(qrtr1));
    unsigned char qrtr2[24]={0};struct qrtr_hdr_v2 *q2=(void *)qrtr2;
    q2->version=QRTR_PROTO_VER_2;q2->type=1;q2->src_node_id=3;q2->src_port_id=0xfffe;q2->dst_node_id=1;q2->dst_port_id=0xfffe;q2->size=3;q2->flags=1;q2->optlen=4;memcpy(qrtr2+sizeof(*q2)+4,"abc",3);hex("qrtr-v2",qrtr2,sizeof(qrtr2));
    struct glink_msg_hdr h={.cmd=GLINK_CMD_VERSION,.param1=GLINK_VERSION_1,.param2=1};hex("glink-version",&h,sizeof(h));
    unsigned char b[16]={0};h.cmd=GLINK_CMD_OPEN;h.param1=1;h.param2=7;memcpy(b,&h,sizeof(h));memcpy(b+sizeof(h),"IPCRTR",7);hex("glink-open",b,sizeof(b));
    struct smem_header *s=(void *)shared;s->initialized=1;s->version[7]=12<<16;
    struct smem_ptable *table=(void *)shared+sizeof(shared)-4096;memcpy(table->magic,"$TOC",4);table->version=1;table->num_entries=1;
    struct smem_ptable_entry *entry=&table->entry[0];entry->offset=0x3000;entry->size=0xc000;entry->host1=1;entry->cacheline=64;
    struct smem_partition_header *part=(void *)shared+entry->offset;memcpy(part->magic,"$PRT",4);part->host1=1;part->size=entry->size;part->offset_free_uncached=sizeof(*part);part->offset_free_cached=part->size;
    add_item(part,SMEM_GLINK_NATIVE_XPRT_DESCRIPTOR,32);add_item(part,SMEM_GLINK_NATIVE_XPRT_FIFO_0,16384);add_item(part,SMEM_GLINK_NATIVE_XPRT_FIFO_1,16384);
    struct smem_private_entry *cached=(void *)part+part->size-64;cached->canary=SMEM_PRIVATE_CANARY;cached->item=420;cached->size=128;part->offset_free_cached=part->size-64-128;
    hex("smem-snapshot",shared,sizeof(shared));
    struct qcom_smem platform={0};struct smem_partition pp={.virt_base=part,.size=entry->size,.cacheline=64};
    if(qcom_smem_alloc_private(&platform,&pp,481,9))exit(3);
    hex("smem-allocated",shared,sizeof(shared));
    unsigned char ring[64]={0};__le32 head=56,tail=40;
    struct glink_smem_pipe pipe={.native={.length=64},.head=&head,.tail=&tail,.fifo=ring};
    unsigned values[3];values[0]=glink_smem_tx_avail(&pipe.native);
    glink_smem_tx_write(&pipe.native,"abcdefghijkl",12,"mnop",4);values[1]=head;values[2]=glink_smem_tx_avail(&pipe.native);
    hex("fifo-values",values,sizeof(values));hex("fifo-published",ring,sizeof(ring));
}
