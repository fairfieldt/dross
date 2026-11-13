/* Executes pinned Linux CE TX/RX descriptor routines with register writes captured. */
#include "ce-source.h"
static void dump(const char *name,const void *ptr,size_t size) {
    const unsigned char *p=ptr;printf("%s ",name);for(size_t i=0;i<size;i++)printf("%02x",p[i]);puts("");
}
void ce_vectors(void) {
    struct ce_desc_64 descriptors[8]={0};
    struct ath10k_ce_ring *ring=calloc(1,sizeof(*ring)+8*sizeof(void *));ring->nentries_mask=7;ring->base_addr_owner_space=descriptors;
    struct ath10k ar={.hw_values=&wcn3990_values};
    struct ath10k_ce_pipe pipe={.ar=&ar,.src_ring=ring,.dest_ring=ring,.src_sz_max=2048};
    if(_ath10k_ce_send_nolock_64(&pipe,NULL,0x712345678ull,1024,0xabc,0))exit(4);
    dump("ce-transmit",&descriptors[0],12);dump("ce-published-index",&published_index,4);
    memset(descriptors,0,sizeof(descriptors));ring->write_index=0;
    if(__ath10k_ce_rx_post_buf_64(&pipe,NULL,0x712345678ull))exit(5);
    dump("ce-receive",&descriptors[0],sizeof(descriptors[0]));
    free(ring);
}
