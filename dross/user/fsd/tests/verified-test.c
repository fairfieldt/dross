/* A block bitmap's verified mark must not outlive the bytes it checked. Each way a cached block's contents can be replaced. */
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <ext4_config.h>
#include <ext4_types.h>
#include <ext4_errno.h>
#include <ext4_blockdev.h>
#include <ext4_bcache.h>
#define BLOCK 4096
#define BLOCKS 16
static unsigned char disk[BLOCKS][BLOCK];
static int reads;
static int open_device(struct ext4_blockdev *b){(void)b;return EOK;}
static int close_device(struct ext4_blockdev *b){(void)b;return EOK;}
static int read_device(struct ext4_blockdev *b,void *buf,uint64_t at,uint32_t n){(void)b;memcpy(buf,disk[at],n*BLOCK);reads++;return EOK;}
static int write_device(struct ext4_blockdev *b,const void *buf,uint64_t at,uint32_t n){(void)b;memcpy(disk[at],buf,n*BLOCK);return EOK;}
EXT4_BLOCKDEV_STATIC_INSTANCE(device,BLOCK,BLOCKS,open_device,read_device,write_device,close_device,0,0);
static struct ext4_bcache cache;
static void verified(struct ext4_block *b){assert(!ext4_block_get(&device,b,5));ext4_bcache_set_flag(b->buf,BC_VERIFIED);}
static int marked(struct ext4_block *b){return ext4_bcache_test_flag(b->buf,BC_VERIFIED);}
int main(void){
    struct ext4_block b;
    assert(!ext4_block_init(&device));
    assert(!ext4_bcache_init_dynamic(&cache,8,BLOCK));
    assert(!ext4_block_bind_bcache(&device,&cache));
    ext4_block_set_lb_size(&device,BLOCK);
    /* Kept while the same bytes stay cached: this is what saves the checksum. */
    verified(&b);assert(!ext4_block_set(&device,&b));
    int before=reads;
    assert(!ext4_block_get(&device,&b,5));assert(reads==before);assert(marked(&b));assert(!ext4_block_set(&device,&b));
    /* Journal replay and group initialization take the block without reading it, to fill it. */
    assert(!ext4_block_get_noread(&device,&b,5));assert(!marked(&b));assert(!ext4_block_set(&device,&b));
    assert(!ext4_block_get(&device,&b,5));assert(!marked(&b));assert(!ext4_block_set(&device,&b));
    /* An aborted transaction drops the buffer's contents: the next get reads the disk. */
    verified(&b);ext4_bcache_clear_dirty(b.buf);assert(!ext4_block_set(&device,&b));
    disk[5][0]^=1;before=reads;
    assert(!ext4_block_get(&device,&b,5));assert(reads==before+1);assert(!marked(&b));assert(!ext4_block_set(&device,&b));
    /* The same, with someone still holding the buffer, so it stays and is read into again. */
    struct ext4_block holder;
    verified(&b);assert(!ext4_block_get(&device,&holder,5));ext4_bcache_clear_dirty(b.buf);assert(!ext4_block_set(&device,&b));
    before=reads;assert(!ext4_block_get(&device,&b,5));assert(b.buf==holder.buf);assert(reads==before+1);assert(!marked(&b));
    assert(!ext4_block_set(&device,&b));assert(!ext4_block_set(&device,&holder));
    /* Evicted, then read again: a new buffer. */
    verified(&b);struct ext4_buf *buf=b.buf;assert(!ext4_block_set(&device,&b));
    ext4_bcache_drop_buf(&cache,buf);
    before=reads;assert(!ext4_block_get(&device,&b,5));assert(reads==before+1);assert(!marked(&b));assert(!ext4_block_set(&device,&b));
    puts("verified mark: replay, abort and eviction clear it");
    return 0;
}
